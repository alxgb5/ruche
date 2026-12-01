use super::*;
use crate::secret::Secret;
use crate::testutil::{MockResponse, MockServer};
use std::sync::atomic::{AtomicBool, Ordering};

fn cache(url: &str, ttl: Duration) -> RepoCache {
    let client = Client::new(Settings {
        api_url: url.to_string(),
        api_version: "2022-11-28".to_string(),
        token: Secret::new("tok-for-cache-tests".to_string()),
        timeout: Duration::from_secs(5),
        user_agent: "ruche-test/0".to_string(),
    })
    .unwrap();
    RepoCache::new(client, ttl)
}

const ONE_REPO: &str = r#"[{"full_name":"o/a","private":false,"permissions":{"admin":true}}]"#;

#[tokio::test]
async fn served_from_memory_while_fresh() {
    let server =
        MockServer::start(|_| MockResponse::json(200, ONE_REPO).header("etag", "\"v1\"")).await;
    let c = cache(&server.url(), Duration::from_secs(3600));
    for _ in 0..3 {
        let v = c.get().await;
        assert_eq!(v.snapshot.unwrap().repos.len(), 1);
        assert!(v.error.is_none());
    }
    assert_eq!(server.count(), 1);
}

#[tokio::test]
async fn refresh_asks_again_with_the_etag() {
    let server = MockServer::start(|r| {
        if r.headers.get("if-none-match").map(String::as_str) == Some("\"v1\"") {
            MockResponse::json(304, "")
        } else {
            MockResponse::json(200, ONE_REPO).header("etag", "\"v1\"")
        }
    })
    .await;
    let c = cache(&server.url(), Duration::from_secs(3600));
    c.get().await;
    let v = c.refresh().await;
    assert_eq!(v.snapshot.unwrap().repos.len(), 1);
    assert_eq!(server.count(), 2);
}

#[tokio::test]
async fn stale_list_is_fetched_again() {
    let server = MockServer::start(|_| MockResponse::json(200, ONE_REPO)).await;
    let c = cache(&server.url(), Duration::ZERO);
    c.get().await;
    c.get().await;
    assert_eq!(server.count(), 2);
}

#[tokio::test]
async fn concurrent_pages_share_one_fetch() {
    let server = MockServer::start(|_| {
        MockResponse::json(200, ONE_REPO).delayed(Duration::from_millis(200))
    })
    .await;
    let c = Arc::new(cache(&server.url(), Duration::from_secs(3600)));
    let (a, b, d) = tokio::join!(c.get(), c.get(), c.get());
    for v in [a, b, d] {
        assert_eq!(v.snapshot.unwrap().repos.len(), 1);
    }
    assert_eq!(server.count(), 1);
}

#[tokio::test]
async fn failure_keeps_the_last_good_list_and_reports_the_reason() {
    let fail = Arc::new(AtomicBool::new(false));
    let f = fail.clone();
    let server = MockServer::start(move |_| {
        if f.load(Ordering::SeqCst) {
            MockResponse::json(500, r#"{"message":"boom"}"#)
        } else {
            MockResponse::json(200, ONE_REPO)
        }
    })
    .await;
    let c = cache(&server.url(), Duration::from_secs(3600));
    assert!(c.get().await.error.is_none());
    fail.store(true, Ordering::SeqCst);
    let v = c.refresh().await;
    assert_eq!(
        v.snapshot.as_ref().unwrap().repos.len(),
        1,
        "old list still shown"
    );
    let err = v.error.unwrap();
    assert!(err.contains("500") && !err.contains("tok-for-cache-tests"));
    fail.store(false, Ordering::SeqCst);
    assert!(c.refresh().await.error.is_none(), "error clears on success");
}

#[tokio::test]
async fn failure_without_a_previous_list_has_no_snapshot() {
    let server =
        MockServer::start(|_| MockResponse::json(401, r#"{"message":"Bad credentials"}"#)).await;
    let c = cache(&server.url(), Duration::from_secs(3600));
    let v = c.get().await;
    assert!(v.snapshot.is_none());
    assert!(v.error.unwrap().contains("token"));
}

#[test]
fn from_config_needs_every_setting() {
    let g = crate::config::Github {
        api_url: None,
        web_url: None,
        api_version: None,
        token: None,
        token_file: None,
        http_timeout: None,
        repo_list_ttl: None,
        repos: Vec::new(),
        runner_group_id: None,
        poll_interval: None,
        idle_runners: None,
        max_concurrent_jobs: None,
    };
    assert!(RepoCache::from_config(&g).is_none());
}
