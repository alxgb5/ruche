use super::*;

fn dog() -> (Watchdog, Instant) {
    (
        Watchdog::new(1200, 2000, Some(Duration::from_secs(60))),
        Instant::now(),
    )
}

#[test]
fn pauses_under_the_low_threshold_and_resumes_above_the_high_one() {
    let (mut w, t0) = dog();
    assert_eq!(w.step(3000, 2, t0), Action::Nothing);
    assert_eq!(w.step(1199, 2, t0), Action::Pause);
    assert!(w.is_paused());
    // Between the two thresholds nothing changes: no flapping.
    assert_eq!(w.step(1500, 2, t0), Action::Nothing);
    assert_eq!(w.step(1999, 2, t0), Action::Nothing);
    assert!(w.is_paused());
    assert_eq!(w.step(2000, 2, t0), Action::Resume(Resume::MemoryRecovered));
    assert!(!w.is_paused());
}

#[test]
fn exactly_the_low_threshold_is_not_a_problem() {
    let (mut w, t0) = dog();
    assert_eq!(w.step(1200, 2, t0), Action::Nothing);
}

#[test]
fn nothing_to_pause_means_no_pause() {
    let (mut w, t0) = dog();
    assert_eq!(w.step(10, 0, t0), Action::Nothing);
    assert!(!w.is_paused());
}

#[test]
fn resumes_when_the_paused_jobs_are_gone() {
    let (mut w, t0) = dog();
    assert_eq!(w.step(100, 3, t0), Action::Pause);
    assert_eq!(w.step(100, 0, t0), Action::Resume(Resume::NothingLeft));
}

#[test]
fn a_pause_that_lasts_too_long_is_ended_and_not_repeated_until_memory_recovers() {
    let (mut w, t0) = dog();
    assert_eq!(w.step(100, 1, t0), Action::Pause);
    assert_eq!(
        w.step(100, 1, t0 + Duration::from_secs(59)),
        Action::Nothing
    );
    assert_eq!(
        w.step(100, 1, t0 + Duration::from_secs(60)),
        Action::Resume(Resume::PausedTooLong)
    );
    // Memory is still low: the same job is not frozen again.
    assert_eq!(
        w.step(100, 1, t0 + Duration::from_secs(61)),
        Action::Nothing
    );
    assert_eq!(
        w.step(1500, 1, t0 + Duration::from_secs(62)),
        Action::Nothing
    );
    // It recovered once to the high threshold: the guard is armed again.
    assert_eq!(
        w.step(2500, 1, t0 + Duration::from_secs(63)),
        Action::Nothing
    );
    assert_eq!(w.step(100, 1, t0 + Duration::from_secs(64)), Action::Pause);
}

#[test]
fn without_a_maximum_the_pause_lasts_as_long_as_memory_is_low() {
    let mut w = Watchdog::new(1200, 2000, None);
    let t0 = Instant::now();
    assert_eq!(w.step(100, 1, t0), Action::Pause);
    assert_eq!(
        w.step(100, 1, t0 + Duration::from_secs(100_000)),
        Action::Nothing
    );
    assert!(w.is_paused());
}
