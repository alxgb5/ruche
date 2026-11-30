use super::*;

#[test]
fn debug_and_display_hide_the_value() {
    let s = Secret::new("abc-very-secret".to_string());
    assert_eq!(format!("{s:?}"), REDACTED);
    assert_eq!(format!("{s}"), REDACTED);
    assert!(!format!("{:?}", Some(&s)).contains("abc"));
}

#[test]
fn redactor_hides_all_known_values() {
    let mut r = Redactor::new();
    r.add(&Secret::new("tok123".to_string()));
    r.add(&Secret::new("tok123456".to_string()));
    r.add(&Secret::new(String::new()));
    let out = r.redact("a tok123456 b tok123 c");
    assert_eq!(out, format!("a {REDACTED} b {REDACTED} c"));
}

#[test]
fn redactor_without_secret_leaves_text_alone() {
    let r = Redactor::new();
    assert_eq!(r.redact("nothing to hide"), "nothing to hide");
}
