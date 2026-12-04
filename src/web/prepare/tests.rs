use super::*;
use crate::config::{Sandbox, SandboxKind};
use crate::ghauth::{self, Auth};
use crate::github::Settings as GithubSettings;
use crate::repos::RepoCache;
use crate::runners::{Manager, Settings as RunnerSettings};
use crate::secret::Secret;
use crate::testutil::{MockResponse, MockServer, Recorded, TempDir};
use crate::vault::{Key, Shared as Stored, Vault};
use crate::web::{AppState, router};
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::Request;
use base64::Engine;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;
use tower::ServiceExt;

const WORKFLOW: &str = "on: push\njobs:\n  build:\n    runs-on: ubuntu-latest\n    steps:\n      - run: echo '<b>'\n  win:\n    runs-on: windows-latest\n";

#[derive(Clone, Copy)]
struct Repo {
    private: bool,
    /// The permissions of the installation.
    granted: &'static str,
    /// GitHub refuses to open the pull request.
    refuses_pr: bool,
}

const NONE: &str = "{}";
const READ: &str = r#"{"contents":"read"}"#;
const WRITE: &str = r#"{"contents":"write","workflows":"write","pull_requests":"write"}"#;

fn answer(repo: Repo, web: &str, r: &Recorded) -> MockResponse {
    let line = r.request_line.as_str();
    let ok = |status, v: serde_json::Value| MockResponse::json(status, &v.to_string());
    if line.starts_with("GET /user/installations/7/repositories") {
        ok(
            200,
            serde_json::json!({"repositories": [
            {"full_name": "o/r", "private": repo.private, "permissions": {"admin": true}}]}),
        )
    } else if line.starts_with("GET /user/installations") {
        let granted: serde_json::Value = serde_json::from_str(repo.granted).unwrap();
        ok(
            200,
            serde_json::json!({"installations": [
            {"id": 7, "account": {"login": "O"}, "permissions": granted}]}),
        )
    } else if line.starts_with("GET /repos/o/r ") {
        ok(
            200,
            serde_json::json!({"default_branch": "main", "private": repo.private}),
        )
    } else if line.starts_with("GET /repos/o/r/contents/.github/workflows?ref=main") {
        ok(
            200,
            serde_json::json!([
            {"name": "ci.yml", "type": "file", "size": 100},
            {"name": "notes.txt", "type": "file", "size": 1}]),
        )
    } else if line.starts_with("GET /repos/o/r/contents/.github/workflows/ci.yml?ref=main") {
        ok(
            200,
            serde_json::json!({"encoding": "base64", "sha": "abc123", "content": base64_of(WORKFLOW)}),
        )
    } else if line.starts_with("GET /repos/o/r/git/ref/heads/main") {
        ok(200, serde_json::json!({"object": {"sha": "head1"}}))
    } else if line.starts_with("POST /repos/o/r/git/refs") {
        ok(201, serde_json::json!({}))
    } else if line.starts_with("PUT /repos/o/r/contents/.github/workflows/ci.yml") {
        ok(200, serde_json::json!({}))
    } else if line.starts_with("POST /repos/o/r/pulls") {
        if repo.refuses_pr {
            ok(
                422,
                serde_json::json!({"message": "Draft pull requests are not supported"}),
            )
        } else {
            ok(
                201,
                serde_json::json!({"html_url": format!("{web}/o/r/pull/5")}),
            )
        }
    } else if line.contains("/actions/runs?status=queued") {
        ok(200, serde_json::json!({"workflow_runs": []}))
    } else if line.contains("/actions/runners") {
        ok(200, serde_json::json!({"runners": []}))
    } else {
        ok(404, serde_json::json!({"message": "Not Found"}))
    }
}

/// Base64 of the workflow, as GitHub sends it.
fn base64_of(text: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(text)
}

struct Env {
    _t: TempDir,
    server: MockServer,
    manager: std::sync::Arc<Manager>,
    app: Router,
    cookie: String,
}

impl Env {
    async fn start(repo: Repo) -> Env {
        let t = TempDir::new();
        t.file("runner/.runner", "{}");
        t.file("runner/bin/Runner.Listener", "#!/bin/sh\n");
        let server =
            MockServer::start_with_url(|url| move |r: &Recorded| answer(repo, &url, r)).await;
        let client = Arc::new(
            Client::new(GithubSettings {
                api_url: server.url(),
                api_version: "2022-11-28".to_string(),
                token: Secret::new("user-token-test".to_string()),
                timeout: Duration::from_secs(5),
                user_agent: "ruche-test/0".to_string(),
            })
            .unwrap(),
        );
        client.use_installations();
        let (key, _) = Key::load_or_create(&t.path().join("key")).unwrap();
        let auth = Auth::open(
            ghauth::Settings {
                web_url: server.url(),
                api_url: server.url(),
                public_url: "https://ruche.example.test".to_string(),
                flow_ttl: Duration::from_secs(600),
                timeout: Duration::from_secs(5),
                user_agent: "ruche-test/0".to_string(),
                env_app: None,
            },
            Arc::new(Stored::new(Vault::new(t.path().join("vault.bin"), key))),
            Some(client.clone()),
        )
        .unwrap();
        let repos = Arc::new(RepoCache::new(client.clone(), Duration::from_secs(3600)));
        let manager = Manager::start(runner_settings(&t), Some(client), Some(repos.clone()))
            .await
            .unwrap();
        let state = AppState::with_auth(
            crate::web::tests::settings(),
            Some(repos),
            Some(manager.clone()),
            None,
            Some(auth),
        );
        let app = router(state);
        let cookie = crate::web::tests::login(&app).await;
        let env = Env {
            _t: t,
            server,
            manager,
            app,
            cookie,
        };
        env.get("/").await; // loads the repository list
        env.manager.connect("o/r").await.unwrap();
        env
    }

    async fn send(&self, method: &str, uri: &str, body: &str) -> (StatusCode, String) {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header("host", "ruche.test")
            .header("origin", "http://ruche.test")
            .header("content-type", "application/x-www-form-urlencoded")
            .header("cookie", &self.cookie)
            .body(Body::from(body.to_string()))
            .unwrap();
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([10, 0, 0, 1], 4000))));
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, String::from_utf8(bytes.to_vec()).unwrap())
    }

    async fn get(&self, uri: &str) -> (StatusCode, String) {
        self.send("GET", uri, "").await
    }

    async fn csrf(&self) -> String {
        crate::web::tests::csrf_in(&self.get("/").await.1)
    }

    /// The requests that change something on GitHub.
    fn writes(&self) -> Vec<Recorded> {
        self.server
            .recorded()
            .into_iter()
            .filter(|r| !r.request_line.starts_with("GET "))
            .collect()
    }

    /// The form of the page, as a browser sends it.
    async fn form(&self, public: bool) -> String {
        let mut body = format!(
            "csrf={}&labels=%5Bself-hosted%5D&job=.github%2Fworkflows%2Fci.yml%3Abuild&sha=.github%2Fworkflows%2Fci.yml%3Aabc123",
            self.csrf().await
        );
        if public {
            body.push_str("&public=yes");
        }
        body
    }
}

fn runner_settings(t: &TempDir) -> RunnerSettings {
    RunnerSettings {
        persistent: false,
        data_dir: t.dir("data"),
        runner_dir: t.dir("runner"),
        entrypoint: PathBuf::from("bin/Runner.Listener"),
        args: vec![],
        check_args: vec![],
        api_url: None,
        name_prefix: "ci-".to_string(),
        labels: vec!["self-hosted".to_string()],
        group_id: 1,
        idle: 0,
        max_jobs: 1,
        poll_interval: Duration::from_secs(60),
        grace: Duration::from_secs(1),
        backoff_min: Duration::from_secs(1),
        backoff_max: Duration::from_secs(2),
        http_timeout: Duration::from_secs(5),
        log_lines: 10,
        recent_jobs: 0,
        limits: crate::proc::Limits::default(),
        worker_name: None,
        proc_dir: None,
        ram: None,
        watchdog_interval: None,
        pause_max: None,
        job_max: None,
        sandbox: Sandbox {
            kind: SandboxKind::None,
            bwrap_path: None,
            net: None,
            pasta_path: None,
            dns_forward: None,
            ro_binds: vec![],
            ro_mounts: vec![],
            rw_binds: vec![],
            symlinks: vec![],
            path: None,
            lang: None,
            pass_env: vec![],
            extra_env: vec![],
        },
        host_env: HashMap::new(),
        auto_update: None,
    }
}

const PAGE: &str = "/repos/o/r/ci";
const OPEN: &str = "/repos/o/r/ci/pull-request";

#[tokio::test]
async fn with_read_rights_the_changes_are_shown_and_nothing_can_be_written() {
    let e = Env::start(Repo {
        private: true,
        granted: READ,
        refuses_pr: false,
    })
    .await;
    assert!(e.get("/").await.1.contains("href=\"/repos/o/r/ci\""));
    let (status, html) = e.get(PAGE).await;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(html.contains("runs-on: [self-hosted]"), "{html}");
    assert!(html.contains("by hand: Windows") || html.contains("by hand: "));
    assert!(html.contains("/o/r/edit/main/.github/workflows/ci.yml"));
    assert!(
        html.contains("echo '&lt;b&gt;'") && !html.contains("<b>'"),
        "escaped"
    );
    assert!(!html.contains(OPEN), "no way to write");
    assert!(!html.contains("This repository is public"));
    let body = e.form(false).await;
    let (status, html) = e.send("POST", OPEN, &body).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(html.contains("does not have the rights"), "{html}");
    assert!(e.writes().is_empty());
}

#[tokio::test]
async fn a_private_repository_without_the_read_right_says_what_to_grant() {
    let e = Env::start(Repo {
        private: true,
        granted: NONE,
        refuses_pr: false,
    })
    .await;
    let (status, html) = e.get(PAGE).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Contents to Read-only"), "{html}");
    assert!(
        !e.server
            .recorded()
            .iter()
            .any(|r| r.request_line.contains("/contents/")),
        "nothing is read"
    );
}

#[tokio::test]
async fn with_write_rights_a_draft_is_opened_from_a_new_branch_only() {
    let e = Env::start(Repo {
        private: true,
        granted: WRITE,
        refuses_pr: false,
    })
    .await;
    let (_, html) = e.get(PAGE).await;
    assert!(html.contains(OPEN) && html.contains("value=\".github/workflows/ci.yml:build\""));
    assert!(
        !html.contains("ci.yml:win\""),
        "a job left to the person has no box"
    );
    assert!(e.writes().is_empty(), "looking changes nothing");

    let body = e.form(false).await;
    let (status, html) = e.send("POST", OPEN, &body).await;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(html.contains("/o/r/pull/5"));
    let writes = e.writes();
    assert_eq!(writes.len(), 3, "{writes:?}");
    let created: serde_json::Value = serde_json::from_str(&writes[0].body).unwrap();
    let branch = created["ref"]
        .as_str()
        .unwrap()
        .strip_prefix("refs/heads/")
        .unwrap()
        .to_string();
    assert!(branch.starts_with(BRANCH_PREFIX), "{branch}");
    assert_eq!(created["sha"], "head1");
    let commit: serde_json::Value = serde_json::from_str(&writes[1].body).unwrap();
    assert_eq!(
        (commit["branch"].as_str(), commit["sha"].as_str()),
        (Some(branch.as_str()), Some("abc123"))
    );
    let new = WORKFLOW.replace("runs-on: ubuntu-latest", "runs-on: [self-hosted]");
    assert_eq!(commit["content"], base64_of(&new));
    let pr: serde_json::Value = serde_json::from_str(&writes[2].body).unwrap();
    assert_eq!(pr["draft"], true);
    assert_eq!(
        (pr["head"].as_str(), pr["base"].as_str()),
        (Some(branch.as_str()), Some("main"))
    );
}

#[tokio::test]
async fn nothing_is_written_when_what_was_seen_is_not_what_is_there() {
    let e = Env::start(Repo {
        private: false,
        granted: WRITE,
        refuses_pr: false,
    })
    .await;
    let (_, html) = e.get(PAGE).await;
    assert!(html.contains("This repository is public") && html.contains("name=\"public\""));
    let good = e.form(true).await;
    for (body, why) in [
        (e.form(false).await, "public"),
        (good.replace("abc123", "old999"), "changed since"),
        (
            good.replace("%5Bself-hosted%5D", "%5Bother%5D"),
            "labels changed",
        ),
        (good.replace("%3Abuild", "%3Awin"), "cannot be changed"),
        (good.replace("job=", "nojob="), "No job"),
    ] {
        let (status, html) = e.send("POST", OPEN, &body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{why}");
        assert!(html.contains(why), "{why}: {html}");
    }
    let forged = good.replace("csrf=", "csrf=x");
    assert_eq!(e.send("POST", OPEN, &forged).await.0, StatusCode::FORBIDDEN);
    assert!(e.writes().is_empty(), "{:?}", e.writes());
}

#[tokio::test]
async fn when_the_draft_is_refused_the_branch_is_named_and_no_other_pull_request_is_made() {
    let e = Env::start(Repo {
        private: true,
        granted: WRITE,
        refuses_pr: true,
    })
    .await;
    let body = e.form(false).await;
    let (status, html) = e.send("POST", OPEN, &body).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert!(
        html.contains(BRANCH_PREFIX) && html.contains("quick_pull=1"),
        "{html}"
    );
    assert_eq!(
        e.writes()
            .iter()
            .filter(|r| r.request_line.starts_with("POST /repos/o/r/pulls"))
            .count(),
        1
    );
}

#[tokio::test]
async fn only_a_signed_in_administrator_and_a_connected_repository() {
    let mut e = Env::start(Repo {
        private: true,
        granted: READ,
        refuses_pr: false,
    })
    .await;
    assert_eq!(e.get("/repos/o/other/ci").await.0, StatusCode::NOT_FOUND);
    e.cookie = String::new();
    assert_eq!(e.get(PAGE).await.0, StatusCode::SEE_OTHER);
    assert_eq!(
        e.send("POST", OPEN, "csrf=x").await.0,
        StatusCode::SEE_OTHER
    );
}
