use super::entry::FileEntry;
use super::filter::Query;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};
use walkdir::WalkDir;

/// Pesquisa recursiva em segundo plano.
pub struct SearchJob {
    #[allow(dead_code)]
    pub root: PathBuf,
    #[allow(dead_code)]
    pub text: String,
    pub hits: Vec<FileEntry>,
    pub done: bool,
    scanned: Arc<AtomicUsize>,
    /// Quantos resultados vieram do índice do Windows Search.
    indexed: Arc<AtomicUsize>,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Vec<FileEntry>>,
    seen: std::collections::HashSet<PathBuf>,
}

impl SearchJob {
    pub fn start(root: PathBuf, text: String, show_hidden: bool, content_mode: bool, use_index: bool) -> SearchJob {
        let query = Query::parse(&text);
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let scanned = Arc::new(AtomicUsize::new(0));
        let indexed = Arc::new(AtomicUsize::new(0));
        // Índice do Windows Search: responde em instantes para pesquisas por nome; a varredura
        // do disco continua em paralelo e completa o que o índice não tiver.
        if use_index && index::available() && !content_mode && query.content.is_empty() {
            if let Some(sql) = index::build_sql(&root, &query.terms) {
                let (tx, cancel, indexed, query) = (tx.clone(), cancel.clone(), indexed.clone(), query.clone());
                std::thread::Builder::new()
                    .name("tabex-search-index".into())
                    .spawn(move || {
                        let now = chrono::Local::now();
                        match index::run(&sql, Duration::from_secs(8)) {
                            Ok(paths) => {
                                let mut batch = Vec::new();
                                for p in paths {
                                    if cancel.load(Ordering::Relaxed) {
                                        return;
                                    }
                                    let Some(fe) = FileEntry::from_path(&p) else { continue };
                                    if (show_hidden || !fe.is_hidden) && query.matches(&fe, &now) {
                                        batch.push(fe);
                                    }
                                }
                                indexed.store(batch.len(), Ordering::Relaxed);
                                if !batch.is_empty() {
                                    let _ = tx.send(batch);
                                }
                            }
                            Err(e) => crate::log::warn(format!("índice do Windows indisponível: {e}")),
                        }
                    })
                    .ok();
            }
        }
        {
            let root = root.clone();
            let cancel = cancel.clone();
            let scanned = scanned.clone();
            std::thread::Builder::new()
                .name("tabex-search".into())
                .spawn(move || {
                    let now = chrono::Local::now();
                    let mut batch = Vec::new();
                    let mut last_flush = Instant::now();
                    let walker = WalkDir::new(&root)
                        .follow_links(false)
                        .min_depth(1)
                        .into_iter()
                        .filter_entry(|e| show_hidden || !e.file_name().to_string_lossy().starts_with('.'));
                    for entry in walker {
                        if cancel.load(Ordering::Relaxed) {
                            return;
                        }
                        let Ok(entry) = entry else { continue };
                        scanned.fetch_add(1, Ordering::Relaxed);
                        let Ok(md) = entry.metadata() else { continue };
                        let name = entry.file_name().to_string_lossy().into_owned();
                        let fe = FileEntry::from_metadata(entry.path().to_path_buf(), name, &md);
                        if !show_hidden && fe.is_hidden {
                            continue;
                        }
                        let hit = if content_mode && !query.terms.is_empty() {
                            // Modo conteúdo: os termos livres valem para o nome OU para o texto do arquivo.
                            let name_only = Query {
                                terms: Vec::new(),
                                content: Vec::new(),
                                ..query.clone()
                            };
                            name_only.matches(&fe, &now)
                                && (query.terms.iter().all(|t| fe.name_lower.contains(t.as_str()))
                                    || file_contains(&fe.path, &query.terms))
                                && (query.content.is_empty() || file_contains(&fe.path, &query.content))
                        } else {
                            query.matches(&fe, &now)
                                && (query.content.is_empty() || file_contains(&fe.path, &query.content))
                        };
                        if hit {
                            batch.push(fe);
                        }
                        if batch.len() >= 200 || last_flush.elapsed() > Duration::from_millis(150) {
                            if !batch.is_empty() && tx.send(std::mem::take(&mut batch)).is_err() {
                                return;
                            }
                            last_flush = Instant::now();
                        }
                    }
                    if !batch.is_empty() {
                        let _ = tx.send(batch);
                    }
                })
                .expect("falha ao iniciar thread de pesquisa");
        }
        SearchJob {
            root,
            text,
            hits: Vec::new(),
            done: false,
            scanned,
            indexed,
            cancel,
            rx,
            seen: std::collections::HashSet::new(),
        }
    }

    /// Recebe novos resultados. Retorna `true` se algo mudou.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        loop {
            match self.rx.try_recv() {
                Ok(batch) => {
                    // O índice e a varredura podem achar o mesmo item.
                    for fe in batch {
                        if self.seen.insert(fe.path.clone()) {
                            self.hits.push(fe);
                            changed = true;
                        }
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if !self.done {
                        self.done = true;
                        changed = true;
                    }
                    break;
                }
            }
        }
        changed
    }

    pub fn indexed(&self) -> usize {
        self.indexed.load(Ordering::Relaxed)
    }

    pub fn scanned(&self) -> usize {
        self.scanned.load(Ordering::Relaxed)
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// O arquivo de texto contém todos os `terms` (sem diferenciar maiúsculas)? Ignora binários e
/// arquivos acima de 20 MB.
pub fn file_contains(path: &std::path::Path, terms: &[String]) -> bool {
    use std::io::Read;
    const MAX: u64 = 20 * 1024 * 1024;
    let Ok(md) = std::fs::metadata(path) else { return false };
    if md.is_dir() || md.len() > MAX || md.len() == 0 {
        return false;
    }
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut head = [0u8; 4096];
    let n = f.read(&mut head).unwrap_or(0);
    if head[..n].contains(&0) {
        return false; // binário
    }
    let mut bytes = head[..n].to_vec();
    if f.read_to_end(&mut bytes).is_err() {
        return false;
    }
    let text = String::from_utf8_lossy(&bytes).to_lowercase();
    terms.iter().all(|t| text.contains(t.as_str()))
}

impl Drop for SearchJob {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Consulta ao índice do Windows Search (via ADODB num PowerShell oculto).
pub mod index {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    pub fn available() -> bool {
        cfg!(windows)
    }

    /// Escapa um termo para uso dentro de `LIKE '%…%'`.
    fn like_escape(term: &str) -> String {
        let mut out = String::new();
        for c in term.chars() {
            match c {
                '\'' => out.push_str("''"),
                '%' | '_' | '[' => {
                    out.push('[');
                    out.push(c);
                    out.push(']');
                }
                c if c.is_control() => {}
                c => out.push(c),
            }
        }
        out
    }

    /// SQL para achar, sob `root`, itens cujo nome contém todos os termos. `None` quando não há
    /// termos simples (curingas `*`/`?` ficam só com a varredura do disco).
    pub fn build_sql(root: &Path, terms: &[String]) -> Option<String> {
        let terms: Vec<&String> = terms.iter().filter(|t| !t.is_empty()).collect();
        if terms.is_empty() || terms.iter().any(|t| t.contains(['*', '?'])) {
            return None;
        }
        let scope = root.to_string_lossy().replace('\'', "''");
        let mut sql = format!("SELECT TOP 5000 System.ItemPathDisplay FROM SystemIndex WHERE SCOPE='file:{scope}'");
        for t in terms {
            sql.push_str(&format!(" AND System.FileName LIKE '%{}%'", like_escape(t)));
        }
        Some(sql)
    }

    #[cfg(windows)]
    pub fn run(sql: &str, timeout: Duration) -> Result<Vec<PathBuf>, String> {
        use std::io::{BufRead, BufReader};
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const SCRIPT: &str = "[Console]::OutputEncoding=[Text.Encoding]::UTF8;\
            $c=New-Object -ComObject ADODB.Connection;\
            $c.Open(\"Provider=Search.CollatorDSO;Extended Properties='Application=Windows';\");\
            $r=$c.Execute($env:TABEX_SQL);\
            while(-not $r.EOF){[Console]::Out.WriteLine($r.Fields.Item(0).Value);$r.MoveNext()}";
        let mut child = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
            .env("TABEX_SQL", sql)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| e.to_string())?;
        let stdout = child.stdout.take().ok_or("sem saída")?;
        let (tx, rx) = std::sync::mpsc::channel::<Vec<PathBuf>>();
        std::thread::spawn(move || {
            let lines = BufReader::new(stdout).lines().map_while(Result::ok);
            let paths = lines
                .filter(|l| !l.trim().is_empty())
                .map(|l| PathBuf::from(l.trim()))
                .collect();
            let _ = tx.send(paths);
        });
        match rx.recv_timeout(timeout) {
            Ok(paths) => {
                let ok = child.wait().map(|s| s.success()).unwrap_or(false);
                if ok || !paths.is_empty() {
                    Ok(paths)
                } else {
                    Err("a consulta ao índice falhou".to_owned())
                }
            }
            Err(_) => {
                let _ = child.kill();
                Err("tempo esgotado".to_owned())
            }
        }
    }

    #[cfg(not(windows))]
    pub fn run(_sql: &str, _timeout: Duration) -> Result<Vec<PathBuf>, String> {
        Err("disponível apenas no Windows".to_owned())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn builds_escaped_sql() {
            let sql = build_sql(Path::new("C:\\Docs"), &["contrato".into(), "2026".into()]).unwrap();
            assert_eq!(
                sql,
                "SELECT TOP 5000 System.ItemPathDisplay FROM SystemIndex WHERE SCOPE='file:C:\\Docs' \
                 AND System.FileName LIKE '%contrato%' AND System.FileName LIKE '%2026%'"
            );
            // aspas e curingas do LIKE não escapam da string
            let sql = build_sql(Path::new("C:\\D'Avila"), &["o'brien".into(), "100%_[x]".into()]).unwrap();
            assert!(sql.contains("SCOPE='file:C:\\D''Avila'"));
            assert!(sql.contains("LIKE '%o''brien%'"));
            assert!(sql.contains("LIKE '%100[%][_][[]x]%'"));
            // sem termos, ou com curingas de arquivo, não usa o índice
            assert!(build_sql(Path::new("C:\\"), &[]).is_none());
            assert!(build_sql(Path::new("C:\\"), &["*.pdf".into()]).is_none());
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn content_search_reads_text_and_skips_binary() {
        let dir = std::env::temp_dir().join(format!("tabex_content_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "Contrato com Cláusula Penal").unwrap();
        std::fs::write(dir.join("b.bin"), [0u8, 1, 2, 3]).unwrap();
        assert!(super::file_contains(
            &dir.join("a.txt"),
            &["cláusula".to_owned(), "contrato".to_owned()]
        ));
        assert!(!super::file_contains(&dir.join("a.txt"), &["multa".to_owned()]));
        assert!(!super::file_contains(&dir.join("b.bin"), &["\u{1}".to_owned()]));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
