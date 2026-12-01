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
