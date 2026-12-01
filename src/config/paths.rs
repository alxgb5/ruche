//! Path helpers: canonical form for paths that may not exist yet, and overlap checks.

use std::fs;
use std::path::{Component, Path, PathBuf};

/// Canonical form of a path and whether it is fully resolved.
///
/// The longest prefix of the RAW path that exists is canonicalized by the system, which follows
/// symbolic links first and applies `..` afterwards (the way the kernel does). `..` is never removed
/// by text processing before links are resolved: `link/..` is the parent of the link target, not
/// the parent of the link. The part that does not exist yet is appended as is; when it still holds
/// a `..` the path cannot be resolved and `false` is returned with it.
pub fn canonical(path: &Path) -> (PathBuf, bool) {
    let parts: Vec<Component> = path.components().collect();
    for split in (0..=parts.len()).rev() {
        let prefix: PathBuf = parts[..split].iter().collect();
        if split == 0 {
            break;
        }
        if let Ok(real) = fs::canonicalize(&prefix) {
            let mut out = real;
            let mut resolved = true;
            for part in &parts[split..] {
                match part {
                    Component::CurDir => {}
                    Component::ParentDir => {
                        resolved = false;
                        out.push("..");
                    }
                    other => out.push(other.as_os_str()),
                }
            }
            return (out, resolved);
        }
    }
    (path.to_path_buf(), false)
}

/// True when one path is the other or contains the other (after canonicalisation).
/// A path that cannot be resolved is treated as overlapping: refusing is the safe answer.
pub fn overlaps(a: &Path, b: &Path) -> bool {
    let ((a, a_ok), (b, b_ok)) = (canonical(a), canonical(b));
    if !a_ok || !b_ok {
        return true;
    }
    a.starts_with(&b) || b.starts_with(&a)
}

/// True when a path holds a `..` component.
pub fn has_parent_component(path: &Path) -> bool {
    path.components().any(|c| matches!(c, Component::ParentDir))
}

#[cfg(test)]
mod tests;
