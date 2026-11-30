use super::*;
use crate::testutil::TempDir;
use std::os::unix::fs::symlink;

#[test]
fn overlap_parent_child_and_same() {
    let t = TempDir::new();
    let a = t.dir("a");
    let child = t.dir("a/b");
    let other = t.dir("c");
    assert!(overlaps(&a, &child));
    assert!(overlaps(&child, &a));
    assert!(overlaps(&a, &a));
    assert!(!overlaps(&a, &other));
}

#[test]
fn sibling_with_common_name_prefix_does_not_overlap() {
    let t = TempDir::new();
    let a = t.dir("data");
    let b = t.dir("data-extra");
    assert!(!overlaps(&a, &b));
}

#[test]
fn symlink_is_resolved() {
    let t = TempDir::new();
    let real = t.dir("real");
    let link = t.path().join("link");
    symlink(&real, &link).unwrap();
    assert!(overlaps(&link, &real));
    assert!(overlaps(&link.join("inner"), &real));
}

#[test]
fn dot_dot_cannot_hide_an_overlap() {
    let t = TempDir::new();
    let real = t.dir("real");
    t.dir("other");
    let sneaky = t.path().join("other").join("..").join("real");
    assert!(overlaps(&sneaky, &real));
}

#[test]
fn missing_paths_are_handled() {
    let t = TempDir::new();
    let real = t.dir("real");
    assert!(overlaps(&real.join("not/yet/created"), &real));
    assert!(!overlaps(&t.path().join("nope"), &real));
}
