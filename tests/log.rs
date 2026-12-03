//! The logger is one per process, so it is tested in a program of its own.

#[allow(dead_code)]
#[path = "../src/testutil.rs"]
mod testutil;

use ruche::log::{self, Level};
use ruche::secret::{Redactor, Secret};
use ruche::{log_debug, log_error, log_info, log_warn};
use testutil::TempDir;

#[test]
fn the_log_keeps_its_level_hides_secrets_and_is_started_once() {
    let t = TempDir::new();
    let file = t.file("ruche.log", "kept from before\n");
    let mut redactor = Redactor::default();
    redactor.add(&Secret::new("first-secret-value".to_string()));
    // Nothing is logged, and nothing fails, before the logger starts.
    log_error!("too early");
    assert!(log::init(Level::Info, Some(&file), redactor).unwrap());

    log_error!("refused with first-secret-value in the message");
    log_warn!("careful");
    log_debug!("a detail below the level");
    // A secret learned while running is hidden from then on.
    log::register_secret(&Secret::new("second-secret-value".to_string()));
    log_info!("token second-secret-value received");

    let other = t.path().join("other.log");
    assert!(
        !log::init(Level::Debug, Some(&other), Redactor::default()).unwrap(),
        "a second start changes nothing"
    );
    log_debug!("still below the level");

    let text = std::fs::read_to_string(&file).unwrap();
    assert!(
        text.starts_with("kept from before\n"),
        "appended, not replaced"
    );
    assert!(text.contains(" ERROR refused with "), "{text}");
    assert!(text.contains(" WARN careful\n"));
    assert!(text.contains(" INFO token "));
    for hidden in [
        "first-secret-value",
        "second-secret-value",
        "below the level",
        "too early",
    ] {
        assert!(!text.contains(hidden), "{hidden}: {text}");
    }
    assert_eq!(text.lines().count(), 4, "{text}");
}
