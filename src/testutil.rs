//! Test helpers. The only way tests create temporary directories.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A temporary directory removed when dropped. Created under the system temp dir, which follows
/// `TMPDIR` (the test command points it to a folder inside the project).
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new() -> TempDir {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let mut rnd = [0u8; 6];
        getrandom::fill(&mut rnd).expect("random bytes");
        let tag: String = rnd.iter().map(|b| format!("{b:02x}")).collect();
        let path =
            std::env::temp_dir().join(format!("ruche-test-{}-{n}-{tag}", std::process::id()));
        fs::create_dir_all(&path).expect("create temp dir");
        // Canonical form, so that comparisons with canonicalized paths work.
        let path = fs::canonicalize(&path).expect("canonicalize temp dir");
        TempDir { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Creates a sub directory and returns its path.
    pub fn dir(&self, name: &str) -> PathBuf {
        let p = self.path.join(name);
        fs::create_dir_all(&p).expect("create sub dir");
        p
    }

    /// Writes a file (creating parents) and returns its path.
    pub fn file(&self, name: &str, content: &str) -> PathBuf {
        let p = self.path.join(name);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(&p, content).expect("write file");
        p
    }
}

impl Default for TempDir {
    fn default() -> Self {
        TempDir::new()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// The sets of state files kept in `tests/formats`, one per version of Ruche, oldest first.
pub fn format_sets() -> Vec<(String, PathBuf)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/formats");
    let mut sets: Vec<(Vec<u64>, String, PathBuf)> = fs::read_dir(root)
        .expect("tests/formats")
        .map(|e| {
            let path = e.expect("entry").path();
            let name = path
                .file_name()
                .expect("name")
                .to_string_lossy()
                .to_string();
            let number = name
                .split('.')
                .map(|n| n.parse().expect("a version"))
                .collect();
            (number, name, path)
        })
        .collect();
    sets.sort();
    assert!(!sets.is_empty());
    sets.into_iter()
        .map(|(_, name, path)| (name, path))
        .collect()
}

/// What the mock server saw of a request.
#[derive(Clone, Debug)]
pub struct Recorded {
    pub request_line: String,
    /// Header names in lower case.
    pub headers: std::collections::HashMap<String, String>,
    /// Body of the request (empty for a request without one).
    pub body: String,
}

/// An answer the mock server sends.
pub struct MockResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
    /// Bytes sent instead of `body` (a binary answer).
    pub raw: Option<Vec<u8>>,
    pub delay: std::time::Duration,
}

impl MockResponse {
    pub fn json(status: u16, body: &str) -> MockResponse {
        MockResponse {
            status,
            headers: vec![("content-type".to_string(), "application/json".to_string())],
            body: body.to_string(),
            raw: None,
            delay: std::time::Duration::ZERO,
        }
    }
    pub fn bytes(status: u16, body: Vec<u8>) -> MockResponse {
        MockResponse {
            status,
            headers: vec![(
                "content-type".to_string(),
                "application/octet-stream".to_string(),
            )],
            body: String::new(),
            raw: Some(body),
            delay: std::time::Duration::ZERO,
        }
    }
    pub fn header(mut self, name: &str, value: &str) -> MockResponse {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }
    pub fn delayed(mut self, delay: std::time::Duration) -> MockResponse {
        self.delay = delay;
        self
    }
}

/// A tiny HTTP server on an ephemeral loopback port, for client tests. One request per connection.
pub struct MockServer {
    pub addr: std::net::SocketAddr,
    pub requests: std::sync::Arc<std::sync::Mutex<Vec<Recorded>>>,
    task: tokio::task::JoinHandle<()>,
}

impl MockServer {
    pub async fn start(
        handler: impl Fn(&Recorded) -> MockResponse + Send + Sync + 'static,
    ) -> MockServer {
        MockServer::start_with_url(move |_| handler).await
    }

    /// Like `start`, for a handler that needs the address of its own server (links to itself).
    pub async fn start_with_url<H>(make: impl FnOnce(String) -> H) -> MockServer
    where
        H: Fn(&Recorded) -> MockResponse + Send + Sync + 'static,
    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind mock");
        let addr = listener.local_addr().expect("mock address");
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let handler = std::sync::Arc::new(make(format!("http://{addr}")));
        let seen = requests.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let handler = handler.clone();
                let seen = seen.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 1024];
                    let head_end = loop {
                        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break i;
                        }
                        match stream.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    };
                    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                    let mut lines = head.split("\r\n");
                    let request_line = lines.next().unwrap_or("").to_string();
                    let mut headers = std::collections::HashMap::new();
                    for line in lines {
                        if let Some((k, v)) = line.split_once(':') {
                            headers.insert(k.trim().to_lowercase(), v.trim().to_string());
                        }
                    }
                    let length: usize = headers
                        .get("content-length")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(0);
                    let body_start = head_end + 4;
                    while buf.len() < body_start + length {
                        match stream.read(&mut chunk).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let body_end = (body_start + length).min(buf.len());
                    let body = String::from_utf8_lossy(&buf[body_start..body_end]).to_string();
                    let recorded = Recorded {
                        request_line,
                        headers,
                        body,
                    };
                    seen.lock().unwrap().push(recorded.clone());
                    let resp = handler(&recorded);
                    if !resp.delay.is_zero() {
                        tokio::time::sleep(resp.delay).await;
                    }
                    let mut out = format!("HTTP/1.1 {} Mock\r\n", resp.status);
                    for (k, v) in &resp.headers {
                        out.push_str(&format!("{k}: {v}\r\n"));
                    }
                    let body = resp.raw.unwrap_or_else(|| resp.body.into_bytes());
                    out.push_str(&format!(
                        "content-length: {}\r\nconnection: close\r\n\r\n",
                        body.len()
                    ));
                    let mut bytes = out.into_bytes();
                    bytes.extend_from_slice(&body);
                    let _ = stream.write_all(&bytes).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        MockServer {
            addr,
            requests,
            task,
        }
    }

    /// Base address of the server.
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    pub fn recorded(&self) -> Vec<Recorded> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[test]
fn temp_dir_is_removed_on_drop() {
    let kept;
    {
        let t = TempDir::new();
        kept = t.path().to_path_buf();
        t.file("a/b.txt", "x");
        assert!(kept.join("a/b.txt").exists());
    }
    assert!(!kept.exists());
}
