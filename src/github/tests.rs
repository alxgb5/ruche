use super::*;
use crate::testutil::{MockResponse, MockServer, Recorded};

const TOKEN: &str = "tok-secret-123";
const VERSION: &str = "2022-11-28";

fn repo(name: &str, private: bool, admin: bool) -> String {
    format!(
        r#"{{"full_name":"{name}","private":{private},"archived":false,"fork":false,"permissions":{{"admin":{admin},"push":true}}}}"#
    )
}

fn list(items: &[String]) -> String {
    format!("[{}]", items.join(","))
}

fn client_with(url: &str, timeout: Duration) -> Client {
    Client::new(Settings {
        api_url: url.to_string(),
        api_version: VERSION.to_string(),
        token: Secret::new(TOKEN.to_string()),
        timeout,
        user_agent: "ruche-test/0".to_string(),
    })
    .unwrap()
}

fn client(url: &str) -> Client {
    client_with(url, Duration::from_secs(5))
}

fn header<'a>(r: &'a Recorded, name: &str) -> Option<&'a str> {
    r.headers.get(name).map(String::as_str)
}

#[tokio::test]
async fn lists_repositories_and_sends_the_expected_headers() {
    let server = MockServer::start(|_| {
        MockResponse::json(
            200,
            &list(&[repo("o/a", true, true), repo("o/b", false, false)]),
        )
    })
    .await;
    let repos = client(&server.url()).list_repos().await.unwrap();
    assert_eq!(
        repos,
        vec![
            Repo {
                full_name: "o/a".into(),
                private: true,
                archived: false,
                fork: false,
                admin: true
            },
            Repo {
                full_name: "o/b".into(),
                private: false,
                archived: false,
                fork: false,
                admin: false
            },
        ]
    );
    let seen = server.recorded();
    assert_eq!(seen.len(), 1);
    assert!(
        seen[0]
            .request_line
            .starts_with("GET /user/repos?per_page=100&sort=full_name ")
    );
    assert_eq!(
        header(&seen[0], "authorization"),
        Some("Bearer tok-secret-123")
    );
    assert_eq!(header(&seen[0], "x-github-api-version"), Some(VERSION));
    assert_eq!(
        header(&seen[0], "accept"),
        Some("application/vnd.github+json")
    );
    assert_eq!(header(&seen[0], "user-agent"), Some("ruche-test/0"));
    assert!(
        !seen[0].request_line.contains(TOKEN),
        "the token never goes in the URL"
    );
}

#[tokio::test]
async fn repository_without_permissions_is_not_admin() {
    let server =
        MockServer::start(|_| MockResponse::json(200, r#"[{"full_name":"o/a","private":false}]"#))
            .await;
    let repos = client(&server.url()).list_repos().await.unwrap();
    assert!(!repos[0].admin && !repos[0].archived && !repos[0].fork);
}

fn two_pages(base: String) -> impl Fn(&Recorded) -> MockResponse + Send + Sync + 'static {
    move |r| {
        if r.request_line.contains("page=2") {
            MockResponse::json(200, &list(&[repo("o/c", false, true)])).header("etag", "\"p2\"")
        } else {
            // The address of the next page holds a comma, as real GitHub addresses can.
            let link = format!(
                "<{base}/user/repos?per_page=100&sort=full_name&page=2&q=a,b>; rel=\"next\", <{base}/user/repos?page=9>; rel=\"last\""
            );
            MockResponse::json(
                200,
                &list(&[repo("o/a", false, true), repo("o/b", false, true)]),
            )
            .header("link", &link)
            .header("etag", "\"p1\"")
        }
    }
}

#[tokio::test]
async fn follows_next_links_whose_address_holds_a_comma() {
    let server = MockServer::start_with_url(two_pages).await;
    let repos = client(&server.url()).list_repos().await.unwrap();
    let names: Vec<&str> = repos.iter().map(|r| r.full_name.as_str()).collect();
    assert_eq!(names, vec!["o/a", "o/b", "o/c"]);
    assert_eq!(server.count(), 2);
}

#[tokio::test]
async fn unchanged_pages_are_revalidated_with_their_etag() {
    let base = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let b = base.clone();
    let server = MockServer::start(move |r| {
        let base = b.lock().unwrap().clone();
        let page2 = r.request_line.contains("page=2");
        let tag = if page2 { "\"p2\"" } else { "\"p1\"" };
        if header(r, "if-none-match") == Some(tag) {
            return MockResponse::json(304, "");
        }
        if page2 {
            MockResponse::json(200, &list(&[repo("o/c", false, true)])).header("etag", tag)
        } else {
            MockResponse::json(200, &list(&[repo("o/a", false, true)]))
                .header(
                    "link",
                    &format!(
                        "<{base}/user/repos?per_page=100&sort=full_name&page=2>; rel=\"next\""
                    ),
                )
                .header("etag", tag)
        }
    })
    .await;
    *base.lock().unwrap() = server.url();
    let c = client(&server.url());
    let first = c.list_repos().await.unwrap();
    let second = c.list_repos().await.unwrap();
    assert_eq!(first, second);
    assert_eq!(first.len(), 2);
    let seen = server.recorded();
    assert_eq!(seen.len(), 4);
    assert_eq!(header(&seen[2], "if-none-match"), Some("\"p1\""));
    assert_eq!(header(&seen[3], "if-none-match"), Some("\"p2\""));
}

#[tokio::test]
async fn a_link_outside_the_api_is_refused_and_never_called() {
    let server = MockServer::start(|_| {
        MockResponse::json(200, &list(&[repo("o/a", false, true)])).header(
            "link",
            "<http://127.0.0.1:9/user/repos?page=2>; rel=\"next\"",
        )
    })
    .await;
    let err = client(&server.url()).list_repos().await.unwrap_err();
    assert_eq!(err, Error::UntrustedLink);
    assert_eq!(server.count(), 1);
}

#[tokio::test]
async fn a_loop_in_the_links_stops() {
    let base = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let b = base.clone();
    let server = MockServer::start(move |r| {
        let base = b.lock().unwrap().clone();
        let target = r.request_line.split(' ').nth(1).unwrap().to_string();
        MockResponse::json(200, &list(&[repo("o/a", false, true)]))
            .header("link", &format!("<{base}{target}>; rel=\"next\""))
    })
    .await;
    *base.lock().unwrap() = server.url();
    let err = client(&server.url()).list_repos().await.unwrap_err();
    assert_eq!(err, Error::Parse);
    assert_eq!(server.count(), 1);
}

#[tokio::test]
async fn limit_answer_with_retry_after_blocks_further_calls() {
    let server = MockServer::start(|_| {
        MockResponse::json(403, r#"{"message":"secondary rate limit"}"#).header("retry-after", "60")
    })
    .await;
    let c = client(&server.url());
    let first = c.list_repos().await.unwrap_err();
    match first {
        Error::RateLimited { retry_after } => {
            assert!(retry_after.as_secs() <= 60 && retry_after.as_secs() > 50)
        }
        other => panic!("expected a rate limit, got {other:?}"),
    }
    let second = c.list_repos().await.unwrap_err();
    assert!(matches!(second, Error::RateLimited { .. }));
    assert_eq!(server.count(), 1, "no new request while the limit lasts");
}

#[tokio::test]
async fn empty_budget_blocks_the_next_call_until_the_reset() {
    let reset = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 30;
    let server = MockServer::start(move |_| {
        MockResponse::json(200, &list(&[repo("o/a", false, true)]))
            .header("x-ratelimit-remaining", "0")
            .header("x-ratelimit-reset", &reset.to_string())
    })
    .await;
    let c = client(&server.url());
    assert_eq!(c.list_repos().await.unwrap().len(), 1);
    let err = c.list_repos().await.unwrap_err();
    assert!(matches!(err, Error::RateLimited { retry_after } if retry_after.as_secs() <= 30));
    assert_eq!(server.count(), 1);
}

#[tokio::test]
async fn forbidden_without_a_limit_reports_the_reason() {
    let server = MockServer::start(|_| {
        MockResponse::json(
            403,
            r#"{"message":"Resource not accessible by personal access token"}"#,
        )
        .header("x-ratelimit-remaining", "4000")
    })
    .await;
    let c = client(&server.url());
    let err = c.list_repos().await.unwrap_err();
    assert_eq!(
        err,
        Error::Forbidden("Resource not accessible by personal access token".to_string())
    );
    // Not a rate limit: the next call goes out again.
    let _ = c.list_repos().await;
    assert_eq!(server.count(), 2);
}

#[tokio::test]
async fn bad_token_is_reported_without_echoing_it() {
    let server =
        MockServer::start(|_| MockResponse::json(401, r#"{"message":"Bad credentials"}"#)).await;
    let err = client(&server.url()).list_repos().await.unwrap_err();
    assert_eq!(err, Error::Unauthorized);
    assert!(!err.to_string().contains(TOKEN));
}

#[tokio::test]
async fn error_body_echoing_the_token_is_redacted() {
    let server = MockServer::start(|r| {
        let echoed = header(r, "authorization").unwrap_or("").to_string();
        MockResponse::json(500, &format!(r#"{{"message":"you sent {echoed}"}}"#))
    })
    .await;
    let err = client(&server.url()).list_repos().await.unwrap_err();
    let text = err.to_string();
    assert!(!text.contains(TOKEN), "{text}");
    assert!(text.contains(crate::secret::REDACTED), "{text}");
    assert!(matches!(err, Error::Status(500, _)));
}

#[tokio::test]
async fn long_error_messages_are_truncated() {
    let long = "x".repeat(5000);
    let server =
        MockServer::start(move |_| MockResponse::json(502, &format!(r#"{{"message":"{long}"}}"#)))
            .await;
    let err = client(&server.url()).list_repos().await.unwrap_err();
    match err {
        Error::Status(502, m) => assert_eq!(m.chars().count(), MESSAGE_MAX_CHARS),
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn malformed_answer_is_a_parse_error() {
    let server = MockServer::start(|_| MockResponse::json(200, "{not json")).await;
    assert_eq!(
        client(&server.url()).list_repos().await.unwrap_err(),
        Error::Parse
    );
    let server =
        MockServer::start(|_| MockResponse::json(200, r#"{"message":"an object, not a list"}"#))
            .await;
    assert_eq!(
        client(&server.url()).list_repos().await.unwrap_err(),
        Error::Parse
    );
}

#[tokio::test]
async fn slow_server_times_out() {
    let server =
        MockServer::start(|_| MockResponse::json(200, "[]").delayed(Duration::from_secs(3))).await;
    let c = client_with(&server.url(), Duration::from_millis(200));
    let err = c.list_repos().await.unwrap_err();
    assert!(matches!(err, Error::Network(_)), "{err:?}");
    assert!(!err.to_string().contains(TOKEN));
}

#[tokio::test]
async fn unreachable_server_is_a_network_error() {
    let port = {
        let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        l.local_addr().unwrap().port()
    };
    let err = client(&format!("http://127.0.0.1:{port}"))
        .list_repos()
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Network(_)), "{err:?}");
    assert!(!err.to_string().contains(TOKEN));
}

#[tokio::test]
async fn redirects_are_not_followed() {
    let server = MockServer::start(|_| {
        MockResponse::json(302, "").header("location", "http://127.0.0.1:9/elsewhere")
    })
    .await;
    let err = client(&server.url()).list_repos().await.unwrap_err();
    assert!(matches!(err, Error::Status(302, _)), "{err:?}");
    assert_eq!(server.count(), 1);
}

#[test]
fn next_link_parsing() {
    assert_eq!(
        next_link("<https://x/a?p=1,2>; rel=\"next\", <https://x/a?p=9>; rel=\"last\""),
        Some("https://x/a?p=1,2".to_string())
    );
    assert_eq!(
        next_link("<https://x/a?p=1>; rel=\"prev\", <https://x/a?p=3>; rel=\"next\""),
        Some("https://x/a?p=3".to_string())
    );
    assert_eq!(next_link("<https://x/a?p=1>; rel=\"last\""), None);
    assert_eq!(next_link(""), None);
    assert_eq!(next_link("garbage <unterminated"), None);
}

#[tokio::test]
async fn repositories_are_sorted_by_name_ignoring_case() {
    let server = MockServer::start(|_| {
        MockResponse::json(
            200,
            &list(&[
                repo("b/zeta", false, true),
                repo("A/alpha", false, true),
                repo("a/beta", false, true),
            ]),
        )
    })
    .await;
    let repos = client(&server.url()).list_repos().await.unwrap();
    let names: Vec<&str> = repos.iter().map(|r| r.full_name.as_str()).collect();
    assert_eq!(names, vec!["A/alpha", "a/beta", "b/zeta"]);
}

#[tokio::test]
async fn jit_runner_is_created_with_the_given_name_and_labels() {
    let server = MockServer::start(|r| {
        assert!(
            r.request_line
                .starts_with("POST /repos/o/r/actions/runners/generate-jitconfig ")
        );
        MockResponse::json(
            201,
            r#"{"runner":{"id":42,"name":"n"},"encoded_jit_config":"cfg-secret-value"}"#,
        )
    })
    .await;
    let c = client(&server.url());
    let labels = vec!["self-hosted".to_string(), "Linux".to_string()];
    let jit = c.generate_jit("o/r", "ruche-1", &labels, 1).await.unwrap();
    assert_eq!(jit.id, 42);
    assert_eq!(jit.config.expose(), "cfg-secret-value");
    assert!(
        !format!("{jit:?}").contains("cfg-secret-value"),
        "Debug hides the config"
    );
}

#[tokio::test]
async fn jit_request_body_holds_name_group_and_labels() {
    use std::sync::{Arc, Mutex};
    // The mock records headers only, so read the body through a raw listener of our own.
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(String::new()));
    let s2 = seen.clone();
    tokio::spawn(async move {
        let (mut st, _) = listener.accept().await.unwrap();
        let mut buf = vec![0u8; 8192];
        let mut total = 0;
        loop {
            let n = st.read(&mut buf[total..]).await.unwrap();
            total += n;
            let text = String::from_utf8_lossy(&buf[..total]).to_string();
            if let Some((head, body)) = text.split_once("\r\n\r\n") {
                let len: usize = head
                    .lines()
                    .find_map(|l| {
                        l.to_lowercase()
                            .strip_prefix("content-length:")
                            .map(|v| v.trim().parse().unwrap())
                    })
                    .unwrap_or(0);
                if body.len() >= len {
                    *s2.lock().unwrap() = body.to_string();
                    break;
                }
            }
        }
        let resp = r#"{"runner":{"id":7},"encoded_jit_config":"x"}"#;
        let out = format!(
            "HTTP/1.1 201 Created\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{resp}",
            resp.len()
        );
        st.write_all(out.as_bytes()).await.unwrap();
    });
    let c = client(&format!("http://{addr}"));
    let labels = vec!["a".to_string(), "b".to_string()];
    c.generate_jit("o/r", "ruche-7", &labels, 3).await.unwrap();
    let body: serde_json::Value = serde_json::from_str(&seen.lock().unwrap()).unwrap();
    assert_eq!(body["name"], "ruche-7");
    assert_eq!(body["runner_group_id"], 3);
    assert_eq!(body["labels"], serde_json::json!(["a", "b"]));
}

#[tokio::test]
async fn jit_failures_are_mapped_and_never_echo_the_token() {
    let server = MockServer::start(|r| {
        let echoed = header(r, "authorization").unwrap_or("").to_string();
        MockResponse::json(
            422,
            &format!(r#"{{"message":"Validation failed {echoed}"}}"#),
        )
    })
    .await;
    let err = client(&server.url())
        .generate_jit("o/r", "n", &[], 1)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Status(422, _)));
    assert!(!err.to_string().contains(TOKEN));

    let server = MockServer::start(|_| {
        MockResponse::json(201, r#"{"runner":{"id":1},"encoded_jit_config":""}"#)
    })
    .await;
    assert_eq!(
        client(&server.url())
            .generate_jit("o/r", "n", &[], 1)
            .await
            .unwrap_err(),
        Error::Parse
    );
}

#[tokio::test]
async fn repository_names_that_could_change_the_path_are_refused() {
    let server = MockServer::start(|_| MockResponse::json(200, r#"{"runners":[]}"#)).await;
    let c = client(&server.url());
    for bad in [
        "",
        "no-slash",
        "o/",
        "/r",
        "o/r/extra",
        "../x/y",
        "o/..",
        "o/r?x=1",
        "o /r",
    ] {
        let err = c.list_runners(bad).await.unwrap_err();
        assert!(matches!(err, Error::Setup(_)), "{bad:?} -> {err:?}");
    }
    assert_eq!(server.count(), 0);
}

#[tokio::test]
async fn runners_are_listed_across_pages() {
    let server = MockServer::start(|r| {
        let page2 = r.request_line.contains("page=2");
        let items: Vec<String> = (0..if page2 { 1 } else { PAGE_SIZE })
            .map(|i| {
                format!(
                    r#"{{"id":{},"name":"r{}","status":"online","busy":false}}"#,
                    i + if page2 { 1000 } else { 0 },
                    i
                )
            })
            .collect();
        MockResponse::json(
            200,
            &format!(r#"{{"total_count":0,"runners":[{}]}}"#, items.join(",")),
        )
    })
    .await;
    let runners = client(&server.url()).list_runners("o/r").await.unwrap();
    assert_eq!(runners.len(), PAGE_SIZE as usize + 1);
    assert_eq!(runners[0].status, "online");
    assert_eq!(server.count(), 2);
}

#[tokio::test]
async fn deleting_a_runner_that_is_gone_is_fine() {
    let server = MockServer::start(|r| {
        if r.request_line.contains("/runners/1 ") {
            MockResponse::json(204, "")
        } else if r.request_line.contains("/runners/2 ") {
            MockResponse::json(404, r#"{"message":"Not Found"}"#)
        } else {
            MockResponse::json(
                403,
                r#"{"message":"Resource not accessible by personal access token"}"#,
            )
        }
    })
    .await;
    let c = client(&server.url());
    assert!(c.delete_runner("o/r", 1).await.is_ok());
    assert!(c.delete_runner("o/r", 2).await.is_ok());
    assert!(matches!(
        c.delete_runner("o/r", 3).await.unwrap_err(),
        Error::Forbidden(_)
    ));
}

#[tokio::test]
async fn queued_jobs_only_count_jobs_these_runners_can_take() {
    let server = MockServer::start(|r| {
        if r.request_line.contains("/actions/runs?status=queued") {
            MockResponse::json(200, r#"{"workflow_runs":[{"id":10},{"id":11}]}"#)
        } else if r.request_line.contains("/runs/10/jobs") {
            MockResponse::json(
                200,
                r#"{"jobs":[
                {"status":"queued","labels":["self-hosted","Linux"]},
                {"status":"in_progress","labels":["self-hosted"]},
                {"status":"queued","labels":["self-hosted","gpu"]}]}"#,
            )
        } else {
            MockResponse::json(
                200,
                r#"{"jobs":[{"status":"queued","labels":["SELF-HOSTED"]}]}"#,
            )
        }
    })
    .await;
    let ours = vec!["self-hosted".to_string(), "linux".to_string()];
    assert_eq!(
        client(&server.url())
            .queued_jobs("o/r", &ours, true)
            .await
            .unwrap(),
        2
    );
    assert_eq!(
        server.count(),
        3,
        "queued runs held jobs: no need to look further"
    );
}

#[tokio::test]
async fn queued_jobs_inside_a_started_run_are_read_only_when_asked() {
    let server = MockServer::start(|r| {
        if r.request_line.contains("/actions/runs?status=queued") {
            MockResponse::json(200, r#"{"workflow_runs":[]}"#)
        } else if r.request_line.contains("/actions/runs?status=in_progress") {
            MockResponse::json(200, r#"{"workflow_runs":[{"id":7}]}"#)
        } else {
            MockResponse::json(
                200,
                r#"{"jobs":[{"status":"completed","labels":["ubuntu-latest"]},
                {"status":"queued","labels":["self-hosted"]}]}"#,
            )
        }
    })
    .await;
    let ours = vec!["self-hosted".to_string()];
    let c = client(&server.url());
    assert_eq!(c.queued_jobs("o/r", &ours, false).await.unwrap(), 0);
    assert_eq!(c.queued_jobs("o/r", &ours, true).await.unwrap(), 1);
}

#[tokio::test]
async fn rate_limit_applies_to_every_call() {
    let server = MockServer::start(|_| {
        MockResponse::json(429, r#"{"message":"slow down"}"#).header("retry-after", "30")
    })
    .await;
    let c = client(&server.url());
    assert!(matches!(
        c.delete_runner("o/r", 1).await.unwrap_err(),
        Error::RateLimited { .. }
    ));
    assert!(matches!(
        c.list_runners("o/r").await.unwrap_err(),
        Error::RateLimited { .. }
    ));
    assert!(matches!(
        c.generate_jit("o/r", "n", &[], 1).await.unwrap_err(),
        Error::RateLimited { .. }
    ));
    assert_eq!(server.count(), 1);
}
