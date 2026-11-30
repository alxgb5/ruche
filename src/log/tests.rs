use super::*;

#[test]
fn timestamp_known_values() {
    assert_eq!(format_timestamp(0), "1970-01-01T00:00:00Z");
    assert_eq!(format_timestamp(951_782_400), "2000-02-29T00:00:00Z");
    assert_eq!(format_timestamp(1_700_000_000), "2023-11-14T22:13:20Z");
}

#[test]
fn level_parse_and_order() {
    assert_eq!(Level::parse("info"), Some(Level::Info));
    assert_eq!(Level::parse("loud"), None);
    assert!(Level::Debug > Level::Error);
}
