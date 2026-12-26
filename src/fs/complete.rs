//! Autocompletar de caminhos para a barra de endereços.

use std::path::PathBuf;

/// Subpastas que completam o caminho digitado: tudo até o último separador é a pasta-base,
/// o restante é o prefixo do nome (sem diferenciar maiúsculas). No máximo `limit` resultados.
pub fn complete_dir(text: &str, limit: usize) -> Vec<PathBuf> {
    let Some(idx) = text.rfind(['/', '\\']) else {
        return Vec::new();
    };
    let (base, prefix) = text.split_at(idx + 1);
    let prefix = prefix.to_lowercase();
    let Ok(rd) = std::fs::read_dir(base) else {
        return Vec::new();
    };
    let mut out: Vec<(String, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let lower = name.to_lowercase();
            if !lower.starts_with(&prefix) || (name.starts_with('.') && !prefix.starts_with('.')) {
                return None;
            }
            // `metadata` segue links; pastas apenas.
            std::fs::metadata(e.path())
                .ok()
                .filter(|m| m.is_dir())
                .map(|_| (lower, e.path()))
        })
        .collect();
    out.sort_by(|a, b| crate::fs::entry::natural_cmp(&a.0, &b.0));
    out.truncate(limit);
    out.into_iter().map(|(_, p)| p).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completes_folders_by_prefix() {
        let dir = std::env::temp_dir().join(format!("tabex_complete_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for d in ["Documentos", "Downloads", "dados10", "dados2", ".oculta"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        std::fs::write(dir.join("doc.txt"), b"x").unwrap();
        let base = format!("{}/", dir.display());
        let names = |t: &str| -> Vec<String> {
            complete_dir(t, 10)
                .iter()
                .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(names(&format!("{base}do")), vec!["Documentos", "Downloads"]);
        assert_eq!(names(&format!("{base}DADOS")), vec!["dados2", "dados10"]);
        assert_eq!(names(&base).len(), 4, "ocultas e arquivos ficam de fora");
        assert_eq!(names(&format!("{base}.o")), vec![".oculta"]);
        assert!(names(&format!("{base}zzz")).is_empty());
        assert!(complete_dir("semseparador", 10).is_empty());
        assert_eq!(complete_dir(&base, 2).len(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
