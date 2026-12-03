use super::*;
use crate::testutil::{MockResponse, MockServer, Recorded};
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn versions_are_ordered_as_semantic_versioning_says() {
    let ordered = [
        "0.1.0-dev",
        "0.1.0-rc.1",
        "0.1.0-rc.2",
        "0.1.0-rc.10",
        "v0.1.0",
        "0.1.1-dev",
        "0.1.9",
        "0.1.10",
        "0.2.0",
        "1.0.0",
    ];
    for pair in ordered.windows(2) {
        assert!(
            parse(pair[0]).unwrap() < parse(pair[1]).unwrap(),
            "{pair:?}"
        );
    }
    assert_eq!(parse("1.2.3+build.5"), parse("1.2.3"));
    for bad in [
        "",
        "1.2",
        "1.2.3.4.5",
        "a.b.c",
        "1.2.3-",
        "1.2.3-<x>",
        "latest",
    ] {
        assert!(parse(bad).is_none(), "{bad}");
    }
}

fn watch(url: &str, current: &str) -> Arc<Watch> {
    Watch::new(Settings {
        url: format!("{url}/latest"),
        interval: Duration::from_secs(3600),
        timeout: Duration::from_secs(5),
        user_agent: "ruche-test".to_string(),
        current: current.to_string(),
    })
    .unwrap()
}

/// A server that always answers this.
async fn answering(status: u16, body: &'static str) -> MockServer {
    MockServer::start(move |_: &Recorded| MockResponse::json(status, body)).await
}

#[tokio::test]
async fn a_newer_release_is_found_with_the_page_of_its_notes() {
    let s = answering(
        200,
        r#"{"tag_name":"v0.2.0","html_url":"http://example.test/notes"}"#,
    )
    .await;
    let w = watch(&s.url(), "0.1.0");
    assert!(w.newer().is_none(), "nothing is known before a check");
    w.check().await.unwrap();
    let n = w.newer().unwrap();
    assert_eq!(n.version, "0.2.0");
    assert_eq!(n.notes_url.as_deref(), Some("http://example.test/notes"));
    // No credential goes with the request.
    let sent = s.recorded();
    assert!(
        sent.iter().all(|r| !r
            .headers
            .keys()
            .any(|k| k.eq_ignore_ascii_case("authorization"))),
        "{sent:?}"
    );
}

#[tokio::test]
async fn the_same_an_older_or_an_unfinished_release_is_not_announced() {
    for (current, body) in [
        ("0.2.0", r#"{"tag_name":"v0.2.0"}"#),
        ("0.3.0-dev", r#"{"tag_name":"v0.2.0"}"#),
        ("0.1.0", r#"{"tag_name":"v0.2.0","prerelease":true}"#),
        ("0.1.0", r#"{"tag_name":"v0.2.0","draft":true}"#),
    ] {
        let s = answering(200, body).await;
        let w = watch(&s.url(), current);
        w.check().await.unwrap();
        assert!(w.newer().is_none(), "{current} {body}");
    }
}

#[tokio::test]
async fn a_link_of_another_protocol_is_not_offered() {
    let s = answering(
        200,
        r#"{"tag_name":"v9.0.0","html_url":"javascript://alert(1)"}"#,
    )
    .await;
    let w = watch(&s.url(), "0.1.0");
    w.check().await.unwrap();
    assert_eq!(w.newer().unwrap().notes_url, None);
}

#[tokio::test]
async fn no_release_yet_is_not_an_error_and_a_failure_keeps_what_was_known() {
    let s = answering(404, "{}").await;
    let w = watch(&s.url(), "0.1.0");
    w.check().await.unwrap();
    assert!(w.newer().is_none());

    let calls = Arc::new(AtomicUsize::new(0));
    let s = MockServer::start(
        move |_: &Recorded| match calls.fetch_add(1, Ordering::SeqCst) {
            0 => MockResponse::json(200, r#"{"tag_name":"v0.2.0"}"#),
            1 => MockResponse::json(500, "{}"),
            _ => MockResponse::json(200, r#"{"tag_name":"nightly"}"#),
        },
    )
    .await;
    let w = watch(&s.url(), "0.1.0");
    w.check().await.unwrap();
    assert!(w.check().await.unwrap_err().contains("500"));
    assert!(w.check().await.unwrap_err().contains("version number"));
    assert_eq!(w.newer().unwrap().version, "0.2.0");
}

#[tokio::test]
async fn the_version_shown_carries_no_build_metadata() {
    let s = answering(200, r#"{"tag_name":"v0.2.0+visit another site"}"#).await;
    let w = watch(&s.url(), "0.1.0");
    w.check().await.unwrap();
    assert_eq!(w.newer().unwrap().version, "0.2.0");
}

#[tokio::test]
async fn a_redirect_is_followed_in_the_same_protocol_only() {
    let s = MockServer::start(|r: &Recorded| {
        if r.request_line.starts_with("GET /latest ") {
            MockResponse::json(302, "{}").header("location", "/moved")
        } else {
            MockResponse::json(200, r#"{"tag_name":"v0.2.0"}"#)
        }
    })
    .await;
    let w = watch(&s.url(), "0.1.0");
    w.check().await.unwrap();
    assert_eq!(w.newer().unwrap().version, "0.2.0");

    // The other protocol is refused before anything is sent: nothing listens there, and the error
    // would otherwise be a failed connection.
    let s = MockServer::start(|_: &Recorded| {
        MockResponse::json(302, "{}").header("location", "https://127.0.0.1:1/latest")
    })
    .await;
    let w = watch(&s.url(), "0.1.0");
    let error = w.check().await.unwrap_err();
    assert!(error.contains("redirected to another protocol"), "{error}");

    let s = MockServer::start(|_: &Recorded| {
        MockResponse::json(302, "{}").header("location", "/latest")
    })
    .await;
    let w = watch(&s.url(), "0.1.0");
    let error = w.check().await.unwrap_err();
    assert!(error.contains("too many times"), "{error}");
}

#[tokio::test]
async fn an_answer_that_is_too_big_is_not_read_to_the_end() {
    let s = MockServer::start(|_: &Recorded| {
        let notes = "x".repeat(MAX_ANSWER);
        MockResponse::json(200, &format!(r#"{{"tag_name":"v9.0.0","body":"{notes}"}}"#))
    })
    .await;
    let w = watch(&s.url(), "0.1.0");
    assert!(w.check().await.unwrap_err().contains("too big"));
    assert!(w.newer().is_none());
}
