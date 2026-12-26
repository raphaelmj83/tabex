//! Arquivos .zip como pastas: listar, extrair e compactar.
//!
//! Um caminho "virtual" é o caminho do .zip seguido do caminho interno, por exemplo
//! `C:\docs\pacote.zip\pasta\arquivo.txt`. [`split`] separa as duas partes.

use super::entry::{kind_for_ext, type_label, FileEntry, FileKind};
use super::ops::{add_bytes, set_current, spawn_job, tick, OpControl, OpJob, OpProgress, UndoTemplate};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

fn zip_err(e: zip::result::ZipError) -> io::Error {
    io::Error::other(format!("zip: {e}"))
}

pub fn is_zip_file(p: &Path) -> bool {
    p.extension().map(|e| e.eq_ignore_ascii_case("zip")).unwrap_or(false) && p.is_file()
}

/// Separa um caminho virtual em (arquivo .zip, caminho interno com `/`). `None` se o caminho
/// não passa por dentro de um .zip.
pub fn split(path: &Path) -> Option<(PathBuf, String)> {
    for anc in path.ancestors() {
        if is_zip_file(anc) {
            let inner = path.strip_prefix(anc).ok()?;
            let inner = inner
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            return Some((anc.to_path_buf(), inner));
        }
    }
    None
}

fn to_system_time(dt: Option<zip::DateTime>) -> Option<SystemTime> {
    use chrono::TimeZone;
    let dt = dt?;
    chrono::Local
        .with_ymd_and_hms(
            dt.year() as i32,
            dt.month() as u32,
            dt.day() as u32,
            dt.hour() as u32,
            dt.minute() as u32,
            dt.second() as u32,
        )
        .single()
        .map(SystemTime::from)
}

fn entry(path: PathBuf, name: String, is_dir: bool, size: u64, modified: Option<SystemTime>) -> FileEntry {
    let ext = if is_dir {
        String::new()
    } else {
        Path::new(&name)
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    };
    FileEntry {
        name_lower: name.to_lowercase(),
        type_label: type_label(&ext, is_dir),
        kind: if is_dir { FileKind::Folder } else { kind_for_ext(&ext) },
        is_dir,
        is_hidden: false,
        size,
        modified,
        created: None,
        ext,
        path,
        name,
    }
}

/// Lista o conteúdo de `inner` (caminho interno, "" = raiz) dentro do .zip.
pub fn list(zip_path: &Path, inner: &str) -> io::Result<Vec<FileEntry>> {
    let file = fs::File::open(zip_path)?;
    let mut archive = zip::ZipArchive::new(file).map_err(zip_err)?;
    let prefix = if inner.is_empty() {
        String::new()
    } else {
        format!("{}/", inner.trim_matches('/'))
    };
    let base = zip_path.join(inner);
    // nome -> (é pasta, tamanho, data)
    let mut found: BTreeMap<String, (bool, u64, Option<SystemTime>)> = BTreeMap::new();
    for i in 0..archive.len() {
        let Ok(f) = archive.by_index_raw(i) else { continue };
        let Some(safe) = f.enclosed_name() else { continue };
        let name = safe
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        let Some(rest) = name.strip_prefix(&prefix) else {
            continue;
        };
        if rest.is_empty() {
            continue;
        }
        match rest.split_once('/') {
            // Algo mais fundo: a primeira parte é uma pasta (talvez implícita).
            Some((dir, _)) => {
                found.entry(dir.to_owned()).or_insert((true, 0, None)).0 = true;
            }
            None => {
                let slot = found.entry(rest.to_owned()).or_insert((f.is_dir(), 0, None));
                slot.0 = slot.0 || f.is_dir();
                slot.1 = f.size();
                slot.2 = to_system_time(f.last_modified());
            }
        }
    }
    Ok(found
        .into_iter()
        .map(|(name, (is_dir, size, modified))| entry(base.join(&name), name, is_dir, size, modified))
        .collect())
}

/// Lista um caminho real ou virtual (dentro de .zip).
pub fn read_any(path: &Path, show_hidden: bool) -> io::Result<Vec<FileEntry>> {
    match split(path) {
        Some((zip, inner)) => list(&zip, &inner),
        None => super::entry::read_dir(path, show_hidden),
    }
}

/// Extrai as entradas escolhidas. `inner` vazio extrai tudo; `strip` é removido do início dos
/// nomes. Entradas com caminho inseguro (absoluto ou com `..`) são recusadas.
fn extract(
    zip_path: &Path,
    inner: &[String],
    strip: &str,
    dest: &Path,
    progress: &Arc<Mutex<OpProgress>>,
    ctrl: &OpControl,
) -> io::Result<()> {
    let mut archive = zip::ZipArchive::new(fs::File::open(zip_path)?).map_err(zip_err)?;
    let strip = if strip.is_empty() {
        String::new()
    } else {
        format!("{}/", strip.trim_matches('/'))
    };
    let wanted = |name: &str| {
        inner.is_empty()
            || inner
                .iter()
                .any(|p| name == p || name.starts_with(&format!("{}/", p.trim_end_matches('/'))))
    };
    // Primeira passada: totais.
    let mut picks: Vec<usize> = Vec::new();
    let mut total = 0u64;
    for i in 0..archive.len() {
        let f = archive.by_index_raw(i).map_err(zip_err)?;
        let raw = f.name().map(|n| n.into_owned()).unwrap_or_default();
        let Some(safe) = f.enclosed_name() else {
            return Err(io::Error::other(format!(
                "entrada com caminho inseguro recusada: {raw}"
            )));
        };
        let name = safe
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        if wanted(&name) {
            total += f.size();
            picks.push(i);
        }
    }
    if let Ok(mut p) = progress.lock() {
        p.total = picks.len().max(1);
        p.total_bytes = total;
        p.started = Some(std::time::Instant::now());
    }
    fs::create_dir_all(dest)?;
    let mut buf = vec![0u8; 1024 * 1024];
    for i in picks {
        ctrl.check()?;
        let mut f = archive.by_index(i).map_err(zip_err)?;
        let Some(safe) = f.enclosed_name() else { continue };
        let name = safe
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        let rel = name.strip_prefix(&strip).unwrap_or(&name);
        if rel.is_empty() {
            continue;
        }
        let out = dest.join(rel);
        set_current(progress, &out);
        if f.is_dir() {
            fs::create_dir_all(&out)?;
        } else {
            if let Some(parent) = out.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut w = fs::File::create(&out)?;
            loop {
                ctrl.check()?;
                let n = f.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                w.write_all(&buf[..n])?;
                add_bytes(progress, n as u64);
            }
            if let Some(m) = to_system_time(f.last_modified()) {
                let _ = w.set_modified(m);
            }
        }
        tick(progress);
    }
    Ok(())
}

pub fn start_extract(zip: PathBuf, inner: Vec<String>, strip: String, dest: PathBuf) -> OpJob {
    let refresh = vec![dest.clone(), dest.parent().map(Path::to_path_buf).unwrap_or_default()];
    spawn_job("Extraindo", refresh, UndoTemplate::None, move |progress, ctrl| {
        extract(&zip, &inner, &strip, &dest, progress, ctrl)
    })
}

/// Extrai um único arquivo interno para uma pasta temporária (para abrir no programa padrão).
pub fn extract_to_temp(zip: &Path, inner: &str) -> io::Result<PathBuf> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    zip.hash(&mut h);
    inner.hash(&mut h);
    let dir = std::env::temp_dir()
        .join("tabex-zip")
        .join(format!("{:016x}", h.finish()));
    let parent = inner.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
    let progress = Arc::new(Mutex::new(OpProgress::default()));
    extract(zip, &[inner.to_owned()], parent, &dir, &progress, &OpControl::default())?;
    let name = inner.rsplit('/').next().unwrap_or(inner);
    Ok(dir.join(name))
}

fn compress(paths: &[PathBuf], dest_zip: &Path, progress: &Arc<Mutex<OpProgress>>, ctrl: &OpControl) -> io::Result<()> {
    // Lista (caminho real, nome no zip, é pasta).
    let mut items: Vec<(PathBuf, String, bool)> = Vec::new();
    let mut total = 0u64;
    for p in paths {
        let Some(root_name) = p.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        if p.is_dir() {
            for e in walkdir::WalkDir::new(p).into_iter().filter_map(Result::ok) {
                let rel = e.path().strip_prefix(p).unwrap_or(e.path());
                let mut name = root_name.clone();
                for c in rel.components() {
                    name.push('/');
                    name.push_str(&c.as_os_str().to_string_lossy());
                }
                let is_dir = e.file_type().is_dir();
                if !is_dir {
                    total += e.metadata().map(|m| m.len()).unwrap_or(0);
                }
                items.push((e.path().to_path_buf(), name, is_dir));
            }
        } else {
            total += fs::metadata(p).map(|m| m.len()).unwrap_or(0);
            items.push((p.clone(), root_name, false));
        }
    }
    if let Ok(mut pr) = progress.lock() {
        pr.total = items.len().max(1);
        pr.total_bytes = total;
        pr.started = Some(std::time::Instant::now());
    }
    let result = (|| -> io::Result<()> {
        let mut w = zip::ZipWriter::new(fs::File::create(dest_zip)?);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .large_file(true);
        let mut buf = vec![0u8; 1024 * 1024];
        for (path, name, is_dir) in &items {
            ctrl.check()?;
            set_current(progress, path);
            if *is_dir {
                w.add_directory(name.as_str(), opts).map_err(zip_err)?;
            } else {
                w.start_file(name.as_str(), opts).map_err(zip_err)?;
                let mut f = fs::File::open(path)?;
                loop {
                    ctrl.check()?;
                    let n = f.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    w.write_all(&buf[..n])?;
                    add_bytes(progress, n as u64);
                }
            }
            tick(progress);
        }
        w.finish().map_err(zip_err)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(dest_zip);
    }
    result
}

pub fn start_compress(paths: Vec<PathBuf>, dest_zip: PathBuf) -> OpJob {
    let refresh = vec![dest_zip.parent().map(Path::to_path_buf).unwrap_or_default()];
    spawn_job("Compactando", refresh, UndoTemplate::None, move |progress, ctrl| {
        compress(&paths, &dest_zip, progress, ctrl)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tabex_zip_{}_{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn ctx() -> (Arc<Mutex<OpProgress>>, OpControl) {
        (Arc::new(Mutex::new(OpProgress::default())), OpControl::default())
    }

    #[test]
    fn compress_list_extract_roundtrip() {
        let dir = tmp("round");
        fs::create_dir_all(dir.join("src/sub")).unwrap();
        fs::write(dir.join("src/a.txt"), b"alfa").unwrap();
        fs::write(dir.join("src/sub/b.txt"), b"beta beta").unwrap();
        fs::write(dir.join("solto.md"), b"# oi").unwrap();
        let zip = dir.join("pacote.zip");
        let (p, c) = ctx();
        compress(&[dir.join("src"), dir.join("solto.md")], &zip, &p, &c).unwrap();
        assert!(is_zip_file(&zip));
        assert_eq!(p.lock().unwrap().done_bytes, 4 + 9 + 4);

        // raiz: pasta "src" e arquivo "solto.md"
        let root = list(&zip, "").unwrap();
        let names: Vec<_> = root.iter().map(|e| (e.name.as_str(), e.is_dir)).collect();
        assert_eq!(names, vec![("solto.md", false), ("src", true)]);
        assert_eq!(root[0].size, 4);
        assert_eq!(root[1].path, zip.join("src"));
        // subpasta e caminho virtual
        let sub = list(&zip, "src").unwrap();
        assert_eq!(
            sub.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            vec!["a.txt", "sub"]
        );
        assert_eq!(
            split(&zip.join("src").join("sub")),
            Some((zip.clone(), "src/sub".to_owned()))
        );
        assert_eq!(split(&zip), Some((zip.clone(), String::new())));
        assert!(split(&dir).is_none());
        assert_eq!(read_any(&zip.join("src/sub"), false).unwrap()[0].name, "b.txt");

        // extrair tudo
        let out = dir.join("saida");
        let (p, c) = ctx();
        extract(&zip, &[], "", &out, &p, &c).unwrap();
        assert_eq!(fs::read(out.join("src/sub/b.txt")).unwrap(), b"beta beta");
        assert_eq!(fs::read(out.join("solto.md")).unwrap(), b"# oi");
        // extrair só uma subpasta, sem o prefixo
        let out2 = dir.join("saida2");
        let (p, c) = ctx();
        extract(&zip, &["src/sub".to_owned()], "src", &out2, &p, &c).unwrap();
        assert!(out2.join("sub/b.txt").exists() && !out2.join("a.txt").exists());
        // arquivo único para pasta temporária
        let t = extract_to_temp(&zip, "src/a.txt").unwrap();
        assert_eq!(fs::read(&t).unwrap(), b"alfa");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn zip_slip_entries_are_refused() {
        let dir = tmp("slip");
        let zip = dir.join("mal.zip");
        {
            let mut w = zip::ZipWriter::new(fs::File::create(&zip).unwrap());
            let o = zip::write::SimpleFileOptions::default();
            w.start_file("ok.txt", o).unwrap();
            w.write_all(b"ok").unwrap();
            w.start_file("../fora.txt", o).unwrap();
            w.write_all(b"x").unwrap();
            w.finish().unwrap();
        }
        // a listagem ignora a entrada insegura
        let names: Vec<_> = list(&zip, "").unwrap().into_iter().map(|e| e.name).collect();
        assert_eq!(names, vec!["ok.txt"]);
        // a extração recusa o pacote e nada sai da pasta de destino
        let out = dir.join("dentro/saida");
        let (p, c) = ctx();
        assert!(extract(&zip, &[], "", &out, &p, &c).is_err());
        assert!(!dir.join("dentro/fora.txt").exists() && !dir.join("fora.txt").exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
