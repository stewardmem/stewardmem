use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::json;

use crate::kernel_proof::{self, ProofKey};

#[path = "bin_common/http.rs"]
mod http;

pub const MAX_INGEST_FILES: usize = 50_000;
pub const MAX_INGEST_BYTES: u64 = 500 * 1024 * 1024;
pub const MAX_REFUSED: usize = 1_000;
pub const NOT_FOLLOWED: i32 = 0;
const PROGRESS_EVERY: usize = 64;
pub const UNPROVEN: &str = "kernel_unproven: the program at BIND_PORT did not prove it is the kernel BRAIN_PROOF_KEY_FILE names, so nothing was sent to it";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub path: PathBuf,
    pub errno: i32,
}

#[derive(Debug, Default)]
pub struct Walk {
    pub files: Vec<PathBuf>,
    pub refused: Vec<Refused>,
    pub refused_total: usize,
    pub unreadable: usize,
}

impl Walk {
    fn refuse(&mut self, path: PathBuf, errno: i32) {
        self.refused_total += 1;
        if self.refused.len() < MAX_REFUSED {
            self.refused.push(Refused { path, errno });
        }
    }

    fn unread(&mut self, path: PathBuf, error: &std::io::Error) {
        self.unreadable += 1;
        self.refuse(path, error.raw_os_error().unwrap_or(NOT_FOLLOWED));
    }
}

fn is_ingestable(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "md" | "markdown"
            | "txt"
            | "rst"
            | "org"
            | "json"
            | "csv"
            | "log"
            | "rs"
            | "py"
            | "js"
            | "ts"
            | "go"
            | "c"
            | "cpp"
            | "h"
            | "java"
            | "sh"
            | "yaml"
            | "yml"
            | "toml"
            | "html"
            | "htm"
    )
}

fn collect_files(root: &Path, dir: &Path, ignore: &[String], walk: &mut Walk) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => return walk.unread(dir.to_path_buf(), &error),
    };
    for entry in entries {
        if walk.files.len() > MAX_INGEST_FILES {
            return;
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => return walk.unread(dir.to_path_buf(), &error),
        };
        let path = entry.path();
        let hidden = entry.file_name().to_string_lossy().starts_with('.');
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(error) => {
                walk.unread(path, &error);
                continue;
            }
        };
        if file_type.is_symlink() {
            if !hidden && !ignore_matches(ignore, &path, root) {
                walk.refuse(path, NOT_FOLLOWED);
            }
        } else if file_type.is_dir() {
            if !hidden && !ignore_matches(ignore, &path, root) {
                collect_files(root, &path, ignore, walk);
            }
        } else if file_type.is_file()
            && !ignore_matches(ignore, &path, root)
            && is_ingestable(&path)
        {
            walk.files.push(path);
        }
    }
}

pub fn walk(root: &Path) -> Result<Walk, String> {
    let ignore = load_brainignore(root);
    let mut walk = Walk::default();
    collect_files(root, root, &ignore, &mut walk);
    if let Some(refused) = walk.refused.iter().find(|refused| refused.path == root) {
        return Err(format!(
            "read_dir {root:?}: {}",
            std::io::Error::from_raw_os_error(refused.errno)
        ));
    }
    walk.files.sort();
    walk.refused.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(walk)
}

pub struct Options<'a> {
    pub base: &'a str,
    pub token: Option<&'a str>,
    pub dry_run: bool,
    pub replace: bool,
    pub source: Option<&'a str>,
    pub domain: Option<&'a str>,
    pub proof: Option<(&'a ProofKey, u16)>,
}

pub enum Step<'a> {
    DryRun { target: &'static str, bytes: usize },
    Ingested(&'a str),
    Empty,
    Unread(&'a std::io::Error),
    Failed { status: u16, body: &'a str },
    Unsent(&'a str),
}

pub trait Sink {
    fn walked(&mut self, total: usize);
    fn file(&mut self, done: usize, total: usize, rel: &Path, step: &Step<'_>);
}

#[derive(Debug, Default)]
pub struct Tally {
    pub files: usize,
    pub ingested: usize,
    pub skipped: usize,
    pub failed: usize,
    pub refused: Vec<Refused>,
    pub refused_total: usize,
}

pub struct Jsonl<W: Write>(pub W);

impl<W: Write> Jsonl<W> {
    fn line(&mut self, phase: &str, done: usize, total: usize) {
        let line = json!({ "phase": phase, "done": done, "total": total });
        if writeln!(self.0, "{line}").is_err() {
            eprintln!("ingest-dir: a progress line was not written");
        }
    }
}

impl<W: Write> Sink for Jsonl<W> {
    fn walked(&mut self, total: usize) {
        self.line("walk", total, total);
    }

    fn file(&mut self, done: usize, total: usize, _rel: &Path, _step: &Step<'_>) {
        if done.is_multiple_of(PROGRESS_EVERY) || done == total {
            self.line("ingest", done, total);
        }
    }
}

pub fn final_line(tally: &Tally) -> String {
    let refused: Vec<serde_json::Value> = tally
        .refused
        .iter()
        .map(
            |refused| json!({ "path": refused.path.display().to_string(), "errno": refused.errno }),
        )
        .collect();
    json!({
        "files": tally.files,
        "ingested": tally.ingested,
        "skipped": tally.skipped,
        "failed": tally.failed,
        "refused": refused,
        "refused_total": tally.refused_total,
    })
    .to_string()
}

fn is_markdown(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown"))
}

fn send(file: &Path, content: &str, opts: &Options<'_>) -> Result<http::HttpResponse, String> {
    if !is_markdown(file) {
        let query: Vec<(String, String)> = opts
            .source
            .map(|source| vec![("source".to_string(), source.to_string())])
            .unwrap_or_default();
        return http::post(
            opts.base,
            "/ingest/memory",
            &query,
            "text/plain",
            content,
            opts.token,
        );
    }
    let mut body = json!({
        "content": content,
        "title": derive_title(file),
        "source_path": std::fs::canonicalize(file)
            .unwrap_or_else(|_| file.to_path_buf())
            .to_string_lossy(),
    });
    if let Some(domain) = opts.domain {
        body["domain"] = json!(domain);
    }
    if opts.replace {
        body["replace"] = json!(true);
    }
    http::post(
        opts.base,
        "/ingest/markdown",
        &[],
        "application/json",
        &body.to_string(),
        opts.token,
    )
}

fn proven(base: &str, (key, port): (&ProofKey, u16)) -> bool {
    key.proven(port, |nonce| {
        let query = [("nonce".to_string(), nonce.to_string())];
        let answer = http::get(base, "/proof", &query, None)
            .ok()
            .filter(|answer| answer.status == 200)?;
        let told: serde_json::Value = serde_json::from_str(&answer.body).ok()?;
        told["proof"].as_str().map(str::to_string)
    })
}

pub fn ingest(root: &Path, opts: &Options<'_>, sink: &mut dyn Sink) -> Result<Tally, String> {
    let mut walk = walk(root)?;
    if walk.files.len() > MAX_INGEST_FILES {
        return Err(format!(
            "too many files: more than {MAX_INGEST_FILES}. Narrow the path or use .brainignore."
        ));
    }
    let total_bytes: u64 = walk
        .files
        .iter()
        .filter_map(|f| std::fs::metadata(f).ok().map(|m| m.len()))
        .sum();
    if total_bytes > MAX_INGEST_BYTES {
        return Err(format!(
            "vault too large: {total_bytes} bytes (max {MAX_INGEST_BYTES}). Narrow the path or use .brainignore."
        ));
    }
    let files = std::mem::take(&mut walk.files);
    let total = files.len();
    sink.walked(total);
    let mut tally = Tally {
        files: total,
        ..Tally::default()
    };
    for (at, file) in files.iter().enumerate() {
        let rel = file.strip_prefix(root).unwrap_or(file);
        let done = at + 1;
        let content = match std::fs::read_to_string(file) {
            Ok(content) => content,
            Err(error) => {
                if error.raw_os_error().is_some() {
                    walk.unread(file.clone(), &error);
                } else {
                    tally.skipped += 1;
                }
                sink.file(done, total, rel, &Step::Unread(&error));
                continue;
            }
        };
        if content.trim().is_empty() {
            tally.skipped += 1;
            sink.file(done, total, rel, &Step::Empty);
            continue;
        }
        if opts.dry_run {
            tally.ingested += 1;
            let target = if is_markdown(file) {
                "/ingest/markdown"
            } else {
                "/ingest/memory"
            };
            let bytes = content.len();
            sink.file(done, total, rel, &Step::DryRun { target, bytes });
            continue;
        }
        if opts.proof.is_some_and(|proof| !proven(opts.base, proof)) {
            return Err(UNPROVEN.to_string());
        }
        match send(file, &content, opts) {
            Ok(answer) if answer.status == 200 && !answer.body.contains("\"success\":false") => {
                tally.ingested += 1;
                sink.file(done, total, rel, &Step::Ingested(&answer.body));
            }
            Ok(answer) => {
                tally.failed += 1;
                let step = Step::Failed {
                    status: answer.status,
                    body: &answer.body,
                };
                sink.file(done, total, rel, &step);
            }
            Err(error) => {
                tally.failed += 1;
                sink.file(done, total, rel, &Step::Unsent(&error));
            }
        }
    }
    walk.refused.sort_by(|a, b| a.path.cmp(&b.path));
    tally.refused = walk.refused;
    tally.refused_total = walk.refused_total;
    Ok(tally)
}

pub fn client_root(argv: &[String]) -> Result<PathBuf, String> {
    let [flag, root, progress, jsonl] = argv else {
        return Err("usage: brain-server --ingest-dir <folder> --progress jsonl".to_string());
    };
    let root = PathBuf::from(root);
    if flag != "--ingest-dir" || progress != "--progress" || jsonl != "jsonl" {
        return Err("usage: brain-server --ingest-dir <folder> --progress jsonl".to_string());
    }
    if !root.is_absolute() || !root.is_dir() {
        return Err(format!("not a folder: {}", root.display()));
    }
    Ok(root)
}

pub fn run_client(argv: &[String]) -> i32 {
    let root = match client_root(argv) {
        Ok(root) => root,
        Err(error) => {
            eprintln!("{error}");
            return 2;
        }
    };
    let port = match crate::server::bootstrap::resolve_bind_port() {
        Ok(port) => port,
        Err(error) => {
            eprintln!("{error}");
            return 2;
        }
    };
    let key = match kernel_proof::configured() {
        Ok(key) => key,
        Err(error) => {
            eprintln!("{error}");
            return 2;
        }
    };
    let base = format!("http://127.0.0.1:{port}");
    let token = crate::config::auth_tokens().into_iter().next();
    let opts = Options {
        base: &base,
        token: token.as_deref(),
        dry_run: false,
        replace: true,
        source: None,
        domain: None,
        proof: key.as_ref().map(|key| (key, port)),
    };
    match ingest(&root, &opts, &mut Jsonl(std::io::stderr())) {
        Ok(tally) => {
            println!("{}", final_line(&tally));
            i32::from(tally.files > 0 && tally.ingested == 0 && tally.failed > 0)
        }
        Err(error) => {
            eprintln!("{error}");
            1
        }
    }
}

/// Minimal glob matcher supporting `*` (any chars) and `**` (across `/`).
fn glob_match(pattern: &str, text: &str) -> bool {
    let pat: Vec<char> = pattern.chars().collect();
    let txt: Vec<char> = text.chars().collect();
    // Recursive backtracking matcher.
    fn matches(pat: &[char], p: usize, txt: &[char], t: usize) -> bool {
        let mut pi = p;
        let mut ti = t;
        while pi < pat.len() {
            match pat[pi] {
                '*' => {
                    if pi + 1 < pat.len() && pat[pi + 1] == '*' {
                        // "**": consume following '/' then match rest greedily
                        if pi + 2 < pat.len() && pat[pi + 2] == '/' {
                            pi += 3;
                            let mut ti2 = ti;
                            while ti2 <= txt.len() {
                                if matches(pat, pi, txt, ti2) {
                                    return true;
                                }
                                ti2 += 1;
                            }
                            return false;
                        }
                        // bare "**" as single star
                        let mut ti2 = ti;
                        while ti2 <= txt.len() {
                            if matches(pat, pi + 1, txt, ti2) {
                                return true;
                            }
                            ti2 += 1;
                        }
                        return false;
                    }
                    // single '*'
                    let mut ti2 = ti;
                    while ti2 <= txt.len() {
                        if matches(pat, pi + 1, txt, ti2) {
                            return true;
                        }
                        ti2 += 1;
                    }
                    return false;
                }
                c if pi < pat.len() && c == txt.get(ti).copied().unwrap_or('\0') => {
                    pi += 1;
                    ti += 1;
                }
                _ => return false,
            }
        }
        ti == txt.len()
    }
    matches(&pat, 0, &txt, 0)
}

/// Check whether `path` (relative to `root`) matches any gitignore-style glob.
fn ignore_matches(patterns: &[String], path: &Path, root: &Path) -> bool {
    let rel = path.strip_prefix(root).unwrap_or(path);
    let rel_str = rel.to_string_lossy().replace('\\', "/");
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    patterns
        .iter()
        .any(|p| glob_match(p, &rel_str) || glob_match(p, &name))
}

fn derive_title(path: &Path) -> String {
    let name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("untitled")
        .to_string();
    name.replace(['_', '-'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn load_brainignore(root: &Path) -> Vec<String> {
    std::fs::read_to_string(root.join(".brainignore"))
        .map(|c| {
            c.lines()
                .map(|l| l.trim())
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
                .map(|l| l.to_string())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn scratch(name: &str) -> PathBuf {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "brain-walk-{name}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).expect("fixture dir");
        dir.canonicalize().expect("fixture dir")
    }

    fn dry(root: &Path) -> (Tally, String) {
        let opts = Options {
            base: "http://127.0.0.1:9",
            token: None,
            dry_run: true,
            replace: false,
            source: None,
            domain: None,
            proof: None,
        };
        let mut sink = Jsonl(Vec::new());
        let tally = ingest(root, &opts, &mut sink).expect("a dry walk");
        (tally, String::from_utf8(sink.0).expect("utf-8 lines"))
    }

    const KEY: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

    type Heard = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

    fn holder(answer: impl Fn(u16, &str, usize) -> String + Send + 'static) -> (u16, Heard) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let heard = Heard::default();
        let kept = heard.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.expect("stream");
                stream
                    .set_read_timeout(Some(std::time::Duration::from_millis(200)))
                    .expect("timeout");
                let mut raw = [0_u8; 8192];
                let read = stream.read(&mut raw).unwrap_or(0);
                let request = String::from_utf8_lossy(&raw[..read]).into_owned();
                let asked = {
                    let mut kept = kept.lock().expect("heard");
                    kept.push(request.clone());
                    kept.iter().filter(|r| r.starts_with("GET /proof")).count()
                };
                let body = request.split_once("nonce=").map_or_else(
                    || "{\"success\":true}".to_string(),
                    |(_, rest)| answer(port, &rest[..64], asked),
                );
                stream
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .ok();
            }
        });
        (port, heard)
    }

    fn sent_to(port: u16, root: &Path) -> Result<Tally, String> {
        let key = ProofKey::parse(KEY).expect("key");
        let opts = Options {
            base: &format!("http://127.0.0.1:{port}"),
            token: Some("shell-bearer"),
            dry_run: false,
            replace: true,
            source: None,
            domain: None,
            proof: Some((&key, port)),
        };
        ingest(root, &opts, &mut Jsonl(Vec::new()))
    }

    fn bearers(heard: &Heard) -> usize {
        let heard = heard.lock().expect("heard");
        heard
            .iter()
            .filter(|request| request.to_lowercase().contains("authorization:"))
            .count()
    }

    fn proof(port: u16, nonce: &str) -> String {
        let key = ProofKey::parse(KEY).expect("key");
        json!({ "proof": key.answer(port, nonce) }).to_string()
    }

    #[test]
    fn a_folder_import_sends_nothing_to_a_listener_that_cannot_prove_itself() {
        let root = scratch("unproven");
        fs::write(root.join("a.md"), "# private words\n").expect("fixture");
        for wrong in [
            |_: u16, _: &str| String::new(),
            |_: u16, nonce: &str| json!({ "proof": nonce }).to_string(),
            |port: u16, nonce: &str| proof(port ^ 1, nonce),
        ] {
            let (port, heard) = holder(move |port, nonce, _| wrong(port, nonce));
            assert_eq!(sent_to(port, &root).err().as_deref(), Some(UNPROVEN));
            assert_eq!(bearers(&heard), 0);
            let heard = heard.lock().expect("heard");
            assert!(heard.iter().all(|r| !r.contains("private words")));
        }
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_folder_import_stops_when_the_port_changes_hands_between_two_files() {
        let root = scratch("taken");
        for name in ["a.md", "b.md", "c.md"] {
            fs::write(root.join(name), "# words\n").expect("fixture");
        }
        let (port, heard) = holder(|port, nonce, _| proof(port, nonce));
        assert_eq!(sent_to(port, &root).map(|tally| tally.ingested), Ok(3));
        assert_eq!(bearers(&heard), 3);
        let (port, heard) = holder(|port, nonce, asked| match asked {
            1 => proof(port, nonce),
            _ => String::new(),
        });
        assert_eq!(sent_to(port, &root).err().as_deref(), Some(UNPROVEN));
        assert_eq!(bearers(&heard), 1);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn the_progress_lines_and_the_final_line() {
        let root = scratch("progress");
        for at in 0..130 {
            fs::write(root.join(format!("note-{at:03}.md")), "# a note\n").expect("fixture");
        }
        let (tally, lines) = dry(&root);
        let lines: Vec<serde_json::Value> = lines
            .lines()
            .map(|line| serde_json::from_str(line).expect("one JSON object a line"))
            .collect();
        assert_eq!(
            lines,
            [
                json!({"phase": "walk", "done": 130, "total": 130}),
                json!({"phase": "ingest", "done": 64, "total": 130}),
                json!({"phase": "ingest", "done": 128, "total": 130}),
                json!({"phase": "ingest", "done": 130, "total": 130}),
            ]
        );
        let last: serde_json::Value =
            serde_json::from_str(&final_line(&tally)).expect("the final line is JSON");
        assert_eq!(
            last,
            json!({
                "files": 130,
                "ingested": 130,
                "skipped": 0,
                "failed": 0,
                "refused": [],
                "refused_total": 0
            })
        );
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_symlinked_directory_is_not_followed_and_is_counted_in_refused() {
        let root = scratch("symlink");
        let outside = scratch("symlink-outside");
        fs::write(outside.join("secret.md"), "# outside\n").expect("fixture");
        fs::write(root.join("kept.md"), "# kept\n").expect("fixture");
        std::os::unix::fs::symlink(&outside, root.join("elsewhere")).expect("fixture link");
        std::os::unix::fs::symlink(outside.join("secret.md"), root.join("alias.md"))
            .expect("fixture link");
        let (tally, _) = dry(&root);
        assert_eq!(tally.files, 1);
        assert_eq!(tally.ingested, 1);
        assert_eq!(
            tally.refused,
            vec![
                Refused {
                    path: root.join("alias.md"),
                    errno: NOT_FOLLOWED
                },
                Refused {
                    path: root.join("elsewhere"),
                    errno: NOT_FOLLOWED
                },
            ]
        );
        let last: serde_json::Value = serde_json::from_str(&final_line(&tally)).expect("json");
        assert_eq!(last["refused_total"], 2);
        assert_eq!(
            last["refused"][1],
            json!({"path": root.join("elsewhere").display().to_string(), "errno": 0})
        );
        fs::remove_dir_all(&root).ok();
        fs::remove_dir_all(&outside).ok();
    }

    #[test]
    fn an_unreadable_folder_is_refused_with_its_errno_and_the_walk_goes_on() {
        let root = scratch("unreadable");
        let shut = root.join("shut");
        fs::create_dir_all(&shut).expect("fixture");
        fs::write(shut.join("hidden.md"), "# hidden\n").expect("fixture");
        fs::write(root.join("open.md"), "# open\n").expect("fixture");
        fs::write(root.join("locked.md"), "# locked\n").expect("fixture");
        fs::set_permissions(&shut, fs::Permissions::from_mode(0o000)).expect("fixture mode");
        fs::set_permissions(root.join("locked.md"), fs::Permissions::from_mode(0o000))
            .expect("fixture mode");
        let (tally, _) = dry(&root);
        fs::set_permissions(&shut, fs::Permissions::from_mode(0o700)).expect("restore");
        assert_eq!(tally.ingested, 1);
        assert_eq!(tally.refused_total, 2);
        let mut refused = tally.refused.clone();
        refused.sort_by(|a, b| a.path.cmp(&b.path));
        assert_eq!(
            refused,
            vec![
                Refused {
                    path: root.join("locked.md"),
                    errno: 13
                },
                Refused {
                    path: shut,
                    errno: 13
                },
            ]
        );
        let unread = walk(&root.join("shut").join("none")).expect_err("a missing root");
        assert!(unread.starts_with("read_dir"), "{unread}");
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn the_refused_list_is_capped_and_the_rest_is_counted() {
        let mut walk = Walk::default();
        for at in 0..MAX_REFUSED + 5 {
            walk.refuse(PathBuf::from(format!("/r/{at}")), NOT_FOLLOWED);
        }
        assert_eq!(walk.refused.len(), MAX_REFUSED);
        assert_eq!(walk.refused_total, MAX_REFUSED + 5);
    }

    #[test]
    fn the_client_mode_takes_one_exact_argv() {
        let root = scratch("argv");
        let argv = |parts: &[&str]| parts.iter().map(|p| p.to_string()).collect::<Vec<_>>();
        let named = root.display().to_string();
        assert_eq!(
            client_root(&argv(&["--ingest-dir", &named, "--progress", "jsonl"]))
                .expect("the exact argv"),
            root
        );
        for wrong in [
            argv(&["--ingest-dir", &named]),
            argv(&["--ingest-dir", &named, "--progress", "text"]),
            argv(&["--ingest-dir", "relative", "--progress", "jsonl"]),
            argv(&["--progress", "jsonl", "--ingest-dir", &named]),
            argv(&["--ingest-dir", &named, "--progress", "jsonl", "--replace"]),
        ] {
            assert!(client_root(&wrong).is_err(), "{wrong:?}");
        }
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn glob_matches_simple_name() {
        assert!(glob_match("*.tmp", "foo.tmp"));
        assert!(!glob_match("*.tmp", "foo.md"));
    }

    #[test]
    fn glob_matches_directory_prefix() {
        assert!(glob_match("draft/**", "draft/note.md"));
        assert!(glob_match("draft/**", "draft/sub/deep.md"));
        assert!(!glob_match("draft/**", "final/note.md"));
    }

    #[test]
    fn glob_matches_exact_name() {
        assert!(glob_match("secret.md", "secret.md"));
        assert!(!glob_match("secret.md", "other.md"));
    }

    #[test]
    fn ignore_skips_brainignore_entries() {
        let root = Path::new("/vault");
        let patterns = vec!["drafts/**".to_string(), "*.tmp".to_string()];
        assert!(ignore_matches(
            &patterns,
            Path::new("/vault/drafts/note.md"),
            root
        ));
        assert!(ignore_matches(
            &patterns,
            Path::new("/vault/scratch.tmp"),
            root
        ));
        assert!(!ignore_matches(
            &patterns,
            Path::new("/vault/keep.md"),
            root
        ));
    }
}
