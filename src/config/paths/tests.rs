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

#[test]
fn dot_dot_after_a_symlink_is_resolved_like_the_kernel_does() {
    // elsewhere/l -> data/slots, so elsewhere/l/.. is data, not elsewhere.
    let t = TempDir::new();
    let data = t.dir("data");
    let slots = t.dir("data/slots");
    t.dir("elsewhere");
    let link = t.path().join("elsewhere").join("l");
    symlink(&slots, &link).unwrap();
    let sneaky = link.join("..");
    assert!(overlaps(&sneaky, &data), "elsewhere/l/.. is the data dir");
    assert!(overlaps(&link.join("..").join("slots"), &data));
    let (resolved, ok) = canonical(&sneaky);
    assert!(ok);
    assert_eq!(resolved, data);
}

#[test]
fn dot_dot_in_a_part_that_does_not_exist_cannot_be_resolved_so_it_counts_as_overlap() {
    let t = TempDir::new();
    let other = t.dir("other");
    assert!(overlaps(
        &other.join("missing").join("..").join(".."),
        &t.dir("anything")
    ));
    let (_, ok) = canonical(&other.join("missing").join(".."));
    assert!(!ok);
}

#[test]
fn parent_component_detection() {
    assert!(has_parent_component(Path::new("/a/../b")));
    assert!(!has_parent_component(Path::new("/a/b/./c")));
}
