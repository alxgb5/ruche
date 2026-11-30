use super::*;
use std::net::Ipv4Addr;

fn ip(last: u8) -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(10, 0, 0, last))
}

#[test]
fn constant_time_eq_compares_content_and_length() {
    assert!(constant_time_eq(b"same", b"same"));
    assert!(!constant_time_eq(b"same", b"sam"));
    assert!(!constant_time_eq(b"same", b"samf"));
    assert!(constant_time_eq(b"", b""));
    assert!(!constant_time_eq(b"", b"x"));
}

#[test]
fn random_tokens_are_long_and_different() {
    let (a, b) = (random_token(), random_token());
    assert_eq!(a.len(), 64);
    assert_ne!(a, b);
    assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
}

#[test]
fn session_expires_and_can_be_removed() {
    let mut s = Sessions::default();
    let t0 = Instant::now();
    let id = s.create(t0, Duration::from_secs(10));
    assert!(s.get(&id, t0 + Duration::from_secs(9)).is_some());
    assert!(s.get(&id, t0 + Duration::from_secs(10)).is_none());
    assert!(s.is_empty());
    let id2 = s.create(t0, Duration::from_secs(10));
    s.remove(&id2);
    assert!(s.get(&id2, t0).is_none());
    assert!(s.get("unknown", t0).is_none());
}

#[test]
fn creating_a_session_drops_expired_ones() {
    let mut s = Sessions::default();
    let t0 = Instant::now();
    s.create(t0, Duration::from_secs(1));
    s.create(t0 + Duration::from_secs(5), Duration::from_secs(1));
    assert_eq!(s.len(), 1);
}

#[test]
fn failures_make_one_source_wait_longer_each_time() {
    let mut t = Throttle::new(4, Duration::from_secs(40));
    let t0 = Instant::now();
    assert!(t.check(ip(1), t0).is_ok());
    t.record_failure(ip(1), t0);
    let w1 = t.check(ip(1), t0).unwrap_err();
    t.record_failure(ip(1), t0 + w1);
    let w2 = t.check(ip(1), t0 + w1).unwrap_err();
    assert_eq!(w1, Duration::from_secs(10));
    assert_eq!(w2, Duration::from_secs(20));
}

#[test]
fn delay_is_capped_at_the_lock_time() {
    let mut t = Throttle::new(2, Duration::from_secs(60));
    let t0 = Instant::now();
    for _ in 0..5 {
        t.record_failure(ip(1), t0);
    }
    assert_eq!(t.check(ip(1), t0).unwrap_err(), Duration::from_secs(60));
}

#[test]
fn one_source_cannot_lock_out_another() {
    let mut t = Throttle::new(3, Duration::from_secs(60));
    let t0 = Instant::now();
    for _ in 0..10 {
        t.record_failure(ip(1), t0);
    }
    assert!(t.check(ip(1), t0).is_err());
    assert!(t.check(ip(2), t0).is_ok());
}

#[test]
fn many_failing_sources_trigger_the_global_lock() {
    let mut t = Throttle::new(3, Duration::from_secs(60));
    let t0 = Instant::now();
    t.record_failure(ip(1), t0);
    t.record_failure(ip(2), t0);
    assert!(t.check(ip(9), t0).is_ok());
    t.record_failure(ip(3), t0);
    assert!(t.check(ip(9), t0).is_err());
    assert!(t.check(ip(9), t0 + Duration::from_secs(61)).is_ok());
}

#[test]
fn success_clears_the_source() {
    let mut t = Throttle::new(3, Duration::from_secs(60));
    let t0 = Instant::now();
    t.record_failure(ip(1), t0);
    t.record_success(ip(1));
    assert!(t.check(ip(1), t0).is_ok());
}

#[test]
fn quiet_sources_are_forgotten() {
    let mut t = Throttle::new(3, Duration::from_secs(60));
    let t0 = Instant::now();
    t.record_failure(ip(1), t0);
    t.record_failure(ip(2), t0 + Duration::from_secs(120));
    assert_eq!(t.sources.len(), 1);
}
