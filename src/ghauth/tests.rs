use super::*;
use crate::github::Settings as GithubSettings;
use crate::testutil::{MockResponse, MockServer, Recorded, TempDir};
use crate::vault::{Key, Shared, Vault};
use std::sync::atomic::{AtomicUsize, Ordering};

const PUBLIC: &str = "https://ruche.example.test";

type Handler = Box<dyn Fn(&Recorded) -> MockResponse + Send + Sync>;

struct Scene {
    t: TempDir,
    server: MockServer,
    auth: Arc<Auth>,
    client: Arc<Client>,
    keyfile: PathBuf,
}

use std::path::PathBuf;

fn json(status: u16, v: serde_json::Value) -> MockResponse {
    MockResponse::json(status, &v.to_string())
}

fn settings(server: &MockServer, ttl: Duration, env_app: Option<AppIdentity>) -> Settings {
    Settings {
        web_url: server.url(),
        api_url: server.url(),
        public_url: PUBLIC.to_string(),
        flow_ttl: ttl,
        timeout: Duration::from_secs(5),
        user_agent: "ruche-test/0".to_string(),
        env_app,
    }
}

fn client_for(server: &MockServer) -> Arc<Client> {
    Arc::new(
        Client::new(GithubSettings {
            api_url: server.url(),
            api_version: "2022-11-28".to_string(),
            token: Secret::new(String::new()),
            timeout: Duration::from_secs(5),
            user_agent: "ruche-test/0".to_string(),
        })
        .unwrap(),
    )
}

async fn scene_with(handler: Handler, ttl: Duration, env_app: Option<AppIdentity>) -> Scene {
    let t = TempDir::new();
    let server = MockServer::start(handler).await;
    let keyfile = t.path().join("key");
    let (key, _) = Key::load_or_create(&keyfile).unwrap();
    let vault = Arc::new(Shared::new(Vault::new(t.path().join("vault.bin"), key)));
    let client = client_for(&server);
    let auth = Auth::open(settings(&server, ttl, env_app), vault, Some(client.clone())).unwrap();
    Scene {
        t,
        server,
        auth,
        client,
        keyfile,
    }
}

async fn scene(handler: Handler) -> Scene {
    scene_with(handler, Duration::from_secs(600), None).await
}

fn reopen(s: &Scene) -> Result<Arc<Auth>, Error> {
    let (key, _) = Key::load_or_create(&s.keyfile).unwrap();
    Auth::open(
        settings(&s.server, Duration::from_secs(600), None),
        Arc::new(Shared::new(Vault::new(s.t.path().join("vault.bin"), key))),
        Some(s.client.clone()),
    )
}

fn stored(s: &Scene) -> Document {
    let (key, _) = Key::load_or_create(&s.keyfile).unwrap();
    Arc::new(Shared::new(Vault::new(s.t.path().join("vault.bin"), key)))
        .read()
        .unwrap()
}

/// A GitHub that knows one App and gives tokens.
fn github(counter: Arc<AtomicUsize>, expires_in: u64) -> Handler {
    Box::new(move |r| {
        let line = r.request_line.as_str();
        if line.starts_with("POST /app-manifests/good-code/conversions") {
            json(
                201,
                serde_json::json!({
                    "id": 1, "slug": "my-ruche", "client_id": "Iv1.fakeclientid",
                    "client_secret": "fake-client-secret", "webhook_secret": "fake-webhook-secret",
                    "pem": "fake-private-key-material"
                }),
            )
        } else if line.starts_with("POST /app-manifests/") {
            json(404, serde_json::json!({"message": "Not Found"}))
        } else if line.starts_with("POST /login/oauth/access_token") {
            let body: serde_json::Value = serde_json::from_str(&r.body).unwrap_or_default();
            if body["grant_type"] == "refresh_token" {
                if body["refresh_token"] == "refresh-old"
                    || body["refresh_token"]
                        .as_str()
                        .is_some_and(|s| s.starts_with("refresh-"))
                {
                    let n = counter.fetch_add(1, Ordering::SeqCst) + 1;
                    return json(
                        200,
                        serde_json::json!({
                            "access_token": format!("access-{n}"), "expires_in": expires_in,
                            "refresh_token": format!("refresh-{n}"), "refresh_token_expires_in": 15_000_000
                        }),
                    );
                }
                return json(200, serde_json::json!({"error": "bad_refresh_token"}));
            }
            if body["code"] == "good" {
                json(
                    200,
                    serde_json::json!({
                        "access_token": "access-0", "expires_in": expires_in,
                        "refresh_token": "refresh-old", "refresh_token_expires_in": 15_000_000
                    }),
                )
            } else {
                json(
                    200,
                    serde_json::json!({"error": "bad_verification_code", "error_description": "leaks-nothing"}),
                )
            }
        } else if line.starts_with("GET /user ") {
            json(200, serde_json::json!({"login": "octocat"}))
        } else {
            json(404, serde_json::json!({"message": "Not Found"}))
        }
    })
}

fn state_of(url: &str) -> String {
    url.split("state=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap()
        .to_string()
}

async fn create_app(s: &Scene) {
    let form = s.auth.manifest_form("My Ruche", None, false).unwrap();
    s.auth
        .finish_manifest("good-code", &form.state)
        .await
        .unwrap();
}

async fn connect(s: &Scene) {
    let url = s.auth.authorize_url().unwrap();
    s.auth
        .finish_authorize("good", &state_of(&url))
        .await
        .unwrap();
}

// ---------------------------------------------------------------- helpers

#[test]
fn the_pkce_challenge_follows_the_standard() {
    // RFC 7636, appendix B.
    assert_eq!(
        challenge_of("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
        "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );
    assert_eq!(base64url(b""), "");
    assert_eq!(base64url(b"f"), "Zg");
    assert_eq!(base64url(b"fo"), "Zm8");
    assert_eq!(base64url(b"foo"), "Zm9v");
    assert_eq!(base64url(&[0xfb, 0xff]), "-_8");
}

#[test]
fn values_put_in_an_address_are_encoded() {
    assert_eq!(encode("a b&c=d/é"), "a%20b%26c%3Dd%2F%C3%A9");
    assert_eq!(encode("Iv1.abc-_~"), "Iv1.abc-_~");
    assert!(
        valid_org("my-org_1")
            && !valid_org("")
            && !valid_org("a/b")
            && !valid_org("a b")
            && !valid_org("..")
    );
}

// ---------------------------------------------------------------- the App

#[tokio::test]
async fn the_manifest_asks_for_the_least_and_names_its_return_addresses() {
    let s = scene(github(Arc::new(AtomicUsize::new(0)), 3600)).await;
    let form = s.auth.manifest_form("My Ruche", None, false).unwrap();
    assert!(
        form.action
            .starts_with(&format!("{}/settings/apps/new?state=", s.server.url())),
        "{}",
        form.action
    );
    assert_eq!(state_of(&form.action), form.state);
    let m: serde_json::Value = serde_json::from_str(&form.manifest).unwrap();
    assert_eq!(m["name"], "My Ruche");
    assert_eq!(m["redirect_url"], format!("{PUBLIC}/github/app/callback"));
    assert_eq!(
        m["callback_urls"],
        serde_json::json!([format!("{PUBLIC}/github/callback")])
    );
    assert_eq!(m["public"], false);
    assert_eq!(
        m["default_permissions"],
        serde_json::json!({"metadata": "read", "actions": "read", "administration": "write", "contents": "read"}),
        "exactly these repository permissions, nothing that can change code"
    );
    assert_eq!(m["default_events"], serde_json::json!([]));
    assert!(m.get("hook_attributes").is_none(), "no webhook");
}

#[tokio::test]
async fn an_organization_has_its_own_address_and_bad_input_is_refused() {
    let s = scene(github(Arc::new(AtomicUsize::new(0)), 3600)).await;
    let form = s.auth.manifest_form("x", Some("my-org"), false).unwrap();
    assert!(
        form.action
            .contains("/organizations/my-org/settings/apps/new?state="),
        "{}",
        form.action
    );
    assert!(s.auth.manifest_form("x", Some("a/../b"), false).is_err());
    assert!(s.auth.manifest_form("", None, false).is_err());
    assert!(s.auth.manifest_form(&"n".repeat(35), None, false).is_err());
    assert!(s.auth.manifest_form("bad\nname", None, false).is_err());
}

#[tokio::test]
async fn the_apps_identity_is_kept_and_its_private_key_and_webhook_secret_are_not() {
    let s = scene(github(Arc::new(AtomicUsize::new(0)), 3600)).await;
    create_app(&s).await;
    let v = s.auth.view();
    assert_eq!(v.app_slug.as_deref(), Some("my-ruche"));
    assert_eq!(
        v.install_url
            .as_deref()
            .map(|u| u.ends_with("/apps/my-ruche/installations/new")),
        Some(true)
    );
    let doc = stored(&s);
    let app = doc.app.unwrap();
    assert_eq!(
        (app.client_id.as_str(), app.client_secret.expose()),
        ("Iv1.fakeclientid", "fake-client-secret")
    );
    let text = format!("{doc:?}", doc = stored(&s));
    assert!(
        !text.contains("webhook")
            && !text.contains("private-key-material")
            && !text.contains("fake-client-secret")
    );
    for r in s.server.recorded() {
        assert!(
            !r.headers.contains_key("authorization"),
            "no credential in the conversion call: {r:?}"
        );
    }
    // A second App cannot be made while one is set up.
    assert!(s.auth.manifest_form("again", None, false).is_err());
}

#[tokio::test]
async fn a_return_from_github_that_this_ruche_did_not_start_is_refused() {
    let s = scene(github(Arc::new(AtomicUsize::new(0)), 3600)).await;
    let form = s.auth.manifest_form("x", None, false).unwrap();
    // Unknown state.
    assert!(s.auth.finish_manifest("good-code", "nope").await.is_err());
    // A bad code.
    let e = s
        .auth
        .finish_manifest("../evil", &form.state)
        .await
        .unwrap_err();
    assert!(e.0.contains("not valid"), "{e}");
    // The state was used by the previous try: single use.
    assert!(
        s.auth
            .finish_manifest("good-code", &form.state)
            .await
            .is_err()
    );
    assert_eq!(
        s.server.count(),
        0,
        "GitHub was not asked anything for refused returns"
    );
}

#[tokio::test]
async fn a_state_of_one_flow_cannot_finish_the_other() {
    let env_app = AppIdentity {
        client_id: "Iv1.fromenv".to_string(),
        client_secret: Secret::new("env-secret".to_string()),
        slug: "env-app".to_string(),
    };
    let s = scene_with(
        github(Arc::new(AtomicUsize::new(0)), 3600),
        Duration::from_secs(600),
        Some(env_app),
    )
    .await;
    let url = s.auth.authorize_url().unwrap();
    // A sign-in state does not finish an App creation...
    assert!(
        s.auth
            .finish_manifest("good-code", &state_of(&url))
            .await
            .is_err()
    );
    // ...and it was used up by that try.
    assert!(
        s.auth
            .finish_authorize("good", &state_of(&url))
            .await
            .is_err()
    );
    assert_eq!(s.server.count(), 0);
}

#[tokio::test]
async fn a_state_expires() {
    let s = scene_with(
        github(Arc::new(AtomicUsize::new(0)), 3600),
        Duration::from_millis(100),
        None,
    )
    .await;
    let form = s.auth.manifest_form("x", None, false).unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;
    let e = s
        .auth
        .finish_manifest("good-code", &form.state)
        .await
        .unwrap_err();
    assert!(
        e.0.contains("too old") || e.0.contains("not one this Ruche started"),
        "{e}"
    );
}

#[tokio::test]
async fn a_refused_conversion_is_a_plain_error() {
    let s = scene(github(Arc::new(AtomicUsize::new(0)), 3600)).await;
    let form = s.auth.manifest_form("x", None, false).unwrap();
    let e = s
        .auth
        .finish_manifest("expired-code", &form.state)
        .await
        .unwrap_err();
    assert!(e.0.contains("404"), "{e}");
    assert!(s.auth.view().app_slug.is_none());
}

#[tokio::test]
async fn an_app_given_by_the_environment_is_used_and_cannot_be_changed_here() {
    let env_app = AppIdentity {
        client_id: "Iv1.fromenv".to_string(),
        client_secret: Secret::new("env-secret".to_string()),
        slug: "env-app".to_string(),
    };
    let s = scene_with(
        github(Arc::new(AtomicUsize::new(0)), 3600),
        Duration::from_secs(600),
        Some(env_app),
    )
    .await;
    let v = s.auth.view();
    assert!(v.app_from_env && v.app_slug.as_deref() == Some("env-app"));
    assert!(
        s.auth.manifest_form("x", None, false).is_err(),
        "no second App"
    );
    assert!(
        s.auth
            .forget_app()
            .await
            .unwrap_err()
            .0
            .contains("environment")
    );
    let url = s.auth.authorize_url().unwrap();
    assert!(url.contains("client_id=Iv1.fromenv"));
}

// ---------------------------------------------------------------- the connection

#[tokio::test]
async fn the_sign_in_gives_a_token_to_the_client_and_stores_it_sealed() {
    let s = scene(github(Arc::new(AtomicUsize::new(0)), 3600)).await;
    assert!(s.auth.authorize_url().is_err(), "no App yet");
    create_app(&s).await;
    let url = s.auth.authorize_url().unwrap();
    assert!(
        url.starts_with(&format!(
            "{}/login/oauth/authorize?client_id=Iv1.fakeclientid&redirect_uri=",
            s.server.url()
        )),
        "{url}"
    );
    assert!(
        url.contains(&encode(&format!("{PUBLIC}/github/callback")))
            && url.contains("code_challenge_method=S256")
    );
    s.auth
        .finish_authorize("good", &state_of(&url))
        .await
        .unwrap();
    let v = s.auth.view();
    assert!(v.connected && v.login.as_deref() == Some("octocat") && v.error.is_none());
    assert!(s.client.is_connected());
    let tokens = stored(&s).tokens.unwrap();
    assert_eq!(tokens.access.expose(), "access-0");
    assert_eq!(tokens.refresh.unwrap().expose(), "refresh-old");
    // The raw file holds none of it.
    let raw = std::fs::read(s.t.path().join("vault.bin")).unwrap();
    assert!(!raw.windows(8).any(|w| w == b"access-0"));
}

#[tokio::test]
async fn the_code_verifier_sent_matches_the_challenge_in_the_address() {
    let s = scene(github(Arc::new(AtomicUsize::new(0)), 3600)).await;
    create_app(&s).await;
    let url = s.auth.authorize_url().unwrap();
    let challenge = url
        .split("code_challenge=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap()
        .to_string();
    s.auth
        .finish_authorize("good", &state_of(&url))
        .await
        .unwrap();
    let post = s
        .server
        .recorded()
        .into_iter()
        .find(|r| r.request_line.starts_with("POST /login/oauth/access_token"))
        .unwrap();
    let body: serde_json::Value = serde_json::from_str(&post.body).unwrap();
    assert_eq!(
        challenge_of(body["code_verifier"].as_str().unwrap()),
        challenge
    );
    assert_eq!(body["redirect_uri"], format!("{PUBLIC}/github/callback"));
    assert_eq!(body["client_id"], "Iv1.fakeclientid");
}

#[tokio::test]
async fn a_refused_sign_in_says_why_without_echoing_what_github_wrote() {
    let s = scene(github(Arc::new(AtomicUsize::new(0)), 3600)).await;
    create_app(&s).await;
    let url = s.auth.authorize_url().unwrap();
    let e = s
        .auth
        .finish_authorize("bad", &state_of(&url))
        .await
        .unwrap_err();
    assert!(
        e.0.contains("bad_verification_code") && !e.0.contains("leaks-nothing"),
        "{e}"
    );
    assert!(!s.auth.view().connected && !s.client.is_connected());
    // The state is used up even by a failed try.
    assert!(
        s.auth
            .finish_authorize("good", &state_of(&url))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn the_token_is_renewed_at_half_of_its_life_and_the_new_pair_is_stored() {
    let counter = Arc::new(AtomicUsize::new(0));
    let s = scene(github(counter.clone(), 2)).await;
    create_app(&s).await;
    connect(&s).await;
    for _ in 0..80 {
        if counter.load(Ordering::SeqCst) >= 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(counter.load(Ordering::SeqCst) >= 1, "renewed");
    tokio::time::sleep(Duration::from_millis(200)).await;
    let tokens = stored(&s).tokens.unwrap();
    assert!(
        tokens.access.expose().starts_with("access-") && tokens.access.expose() != "access-0",
        "the store holds the new token"
    );
    assert!(tokens.refresh.unwrap().expose().starts_with("refresh-"));
    assert!(s.client.is_connected() && s.auth.view().connected);
}

#[tokio::test]
async fn a_refresh_token_that_github_refuses_ends_the_connection_with_a_clear_message() {
    // The server refuses every refresh token that is not "refresh-…".
    let handler: Handler = Box::new(|r| {
        if r.request_line.starts_with("POST /login/oauth/access_token") {
            let body: serde_json::Value = serde_json::from_str(&r.body).unwrap_or_default();
            if body["grant_type"] == "refresh_token" {
                return json(200, serde_json::json!({"error": "bad_refresh_token"}));
            }
            return json(
                200,
                serde_json::json!({"access_token": "a0", "expires_in": 2, "refresh_token": "r0"}),
            );
        }
        if r.request_line.starts_with("POST /app-manifests/") {
            return json(
                201,
                serde_json::json!({"slug": "s", "client_id": "Iv1.x", "client_secret": "cs"}),
            );
        }
        json(404, serde_json::json!({}))
    });
    let s = scene(handler).await;
    create_app(&s).await;
    connect(&s).await;
    for _ in 0..80 {
        if !s.auth.view().connected {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let v = s.auth.view();
    assert!(!v.connected && !s.client.is_connected());
    assert!(v.error.unwrap().contains("connect again"));
    assert!(
        stored(&s).tokens.is_none(),
        "the dead tokens are gone from the store"
    );
    assert!(stored(&s).app.is_some(), "the App stays");
}

#[tokio::test]
async fn a_temporary_failure_of_the_renewal_keeps_the_connection_and_tries_again() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let handler: Handler = Box::new(move |r| {
        if r.request_line.starts_with("POST /login/oauth/access_token") {
            let body: serde_json::Value = serde_json::from_str(&r.body).unwrap_or_default();
            if body["grant_type"] == "refresh_token" {
                let n = c.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    return json(503, serde_json::json!({}));
                }
                return json(
                    200,
                    serde_json::json!({"access_token": "a1", "expires_in": 3600, "refresh_token": "r1"}),
                );
            }
            return json(
                200,
                serde_json::json!({"access_token": "a0", "expires_in": 4, "refresh_token": "r0"}),
            );
        }
        if r.request_line.starts_with("POST /app-manifests/") {
            return json(
                201,
                serde_json::json!({"slug": "s", "client_id": "Iv1.x", "client_secret": "cs"}),
            );
        }
        json(404, serde_json::json!({}))
    });
    let s = scene(handler).await;
    create_app(&s).await;
    connect(&s).await;
    for _ in 0..120 {
        if calls.load(Ordering::SeqCst) >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(calls.load(Ordering::SeqCst) >= 2, "tried again");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(s.auth.view().connected && s.client.is_connected());
    assert_eq!(stored(&s).tokens.unwrap().access.expose(), "a1");
}

#[tokio::test]
async fn disconnecting_keeps_the_app_and_forgetting_it_removes_everything() {
    let s = scene(github(Arc::new(AtomicUsize::new(0)), 3600)).await;
    create_app(&s).await;
    connect(&s).await;
    s.auth.disconnect().await.unwrap();
    assert!(!s.auth.view().connected && !s.client.is_connected());
    let doc = stored(&s);
    assert!(doc.tokens.is_none() && doc.app.is_some());
    connect(&s).await;
    s.auth.forget_app().await.unwrap();
    let doc = stored(&s);
    assert!(doc.tokens.is_none() && doc.app.is_none());
    assert!(s.auth.view().app_slug.is_none() && !s.client.is_connected());
}

#[tokio::test]
async fn after_a_restart_the_stored_connection_is_used_again() {
    let s = scene(github(Arc::new(AtomicUsize::new(0)), 3600)).await;
    create_app(&s).await;
    connect(&s).await;
    // A new process: a client with no token, an Auth opened on the same store.
    let fresh = client_for(&s.server);
    let (key, _) = Key::load_or_create(&s.keyfile).unwrap();
    let again = Auth::open(
        settings(&s.server, Duration::from_secs(600), None),
        Arc::new(Shared::new(Vault::new(s.t.path().join("vault.bin"), key))),
        Some(fresh.clone()),
    )
    .unwrap();
    assert!(!fresh.is_connected(), "nothing until start");
    again.start();
    assert!(fresh.is_connected());
    let v = again.view();
    assert!(
        v.connected
            && v.login.as_deref() == Some("octocat")
            && v.app_slug.as_deref() == Some("my-ruche")
    );
}

#[tokio::test]
async fn a_store_that_cannot_be_read_stops_the_start_with_the_reason() {
    let s = scene(github(Arc::new(AtomicUsize::new(0)), 3600)).await;
    create_app(&s).await;
    // Another key.
    let other = Key::load_or_create(&s.t.path().join("other-key"))
        .unwrap()
        .0;
    let e = Auth::open(
        settings(&s.server, Duration::from_secs(600), None),
        Arc::new(Shared::new(Vault::new(s.t.path().join("vault.bin"), other))),
        None,
    )
    .err()
    .unwrap();
    assert!(e.0.contains("wrong key or damaged"), "{e}");
    assert!(reopen(&s).is_ok(), "with the right key it opens");
}

// ---------------------------------------------------------------- races and revocation

/// A GitHub whose renewal answers slowly (`delay`) with a new pair named after `tag`.
fn slow_renewal(delay: Duration, tag: &'static str, revokes: Arc<AtomicUsize>) -> Handler {
    Box::new(move |r| {
        let line = r.request_line.as_str();
        if line.starts_with("POST /app-manifests/") {
            return json(
                201,
                serde_json::json!({"slug": "s", "client_id": "Iv1.x", "client_secret": "cs"}),
            );
        }
        if line.starts_with("DELETE /applications/") {
            revokes.fetch_add(1, Ordering::SeqCst);
            return MockResponse::json(204, "");
        }
        if line.starts_with("POST /login/oauth/access_token") {
            let body: serde_json::Value = serde_json::from_str(&r.body).unwrap_or_default();
            if body["grant_type"] == "refresh_token" {
                return json(200, serde_json::json!({"access_token": format!("renewed-{tag}"), "expires_in": 3600, "refresh_token": format!("refresh-{tag}")})).delayed(delay);
            }
            let code = body["code"].as_str().unwrap_or("");
            // The second sign-in gets a long life: a renewal of the new connection would answer with
            // the same text as the late one these tests look for.
            let life = if code == "c2" { 3600 } else { 2 };
            return json(
                200,
                serde_json::json!({"access_token": format!("first-{code}"), "expires_in": life, "refresh_token": format!("r-{code}")}),
            );
        }
        if line.starts_with("GET /user ") {
            return json(200, serde_json::json!({"login": "octocat"}));
        }
        json(404, serde_json::json!({}))
    })
}

async fn wait_until_renewal_is_in_flight(s: &Scene) {
    // The access token lives 2 s: the renewal starts after 1 s and the answer takes longer.
    for _ in 0..100 {
        if s.server.recorded().iter().any(|r| {
            r.request_line.starts_with("POST /login/oauth/access_token")
                && r.body.contains("refresh_token")
        }) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("no renewal started");
}

#[tokio::test]
async fn a_disconnection_during_a_renewal_is_not_undone_by_the_answer() {
    let s = scene(slow_renewal(
        Duration::from_millis(1500),
        "a",
        Arc::new(AtomicUsize::new(0)),
    ))
    .await;
    create_app(&s).await;
    let url = s.auth.authorize_url().unwrap();
    s.auth
        .finish_authorize("c1", &state_of(&url))
        .await
        .unwrap();
    wait_until_renewal_is_in_flight(&s).await;
    s.auth.disconnect().await.unwrap();
    assert!(stored(&s).tokens.is_none());
    // The slow answer arrives now.
    tokio::time::sleep(Duration::from_millis(2000)).await;
    assert!(
        stored(&s).tokens.is_none(),
        "the store was not written again"
    );
    assert!(!s.auth.view().connected && !s.client.is_connected());
    // And after a restart it is still disconnected.
    let again = reopen(&s).unwrap();
    again.start();
    assert!(!again.view().connected);
}

#[tokio::test]
async fn forgetting_the_app_during_a_renewal_leaves_nothing_behind() {
    let s = scene(slow_renewal(
        Duration::from_millis(1500),
        "b",
        Arc::new(AtomicUsize::new(0)),
    ))
    .await;
    create_app(&s).await;
    let url = s.auth.authorize_url().unwrap();
    s.auth
        .finish_authorize("c1", &state_of(&url))
        .await
        .unwrap();
    wait_until_renewal_is_in_flight(&s).await;
    s.auth.forget_app().await.unwrap();
    tokio::time::sleep(Duration::from_millis(2000)).await;
    let doc = stored(&s);
    assert!(doc.tokens.is_none() && doc.app.is_none(), "{doc:?}");
    let again = reopen(&s).unwrap();
    again.start();
    let v = again.view();
    assert!(!v.connected && v.app_slug.is_none());
}

#[tokio::test]
async fn a_new_sign_in_during_a_renewal_of_the_old_connection_keeps_the_new_tokens() {
    let s = scene(slow_renewal(
        Duration::from_millis(1500),
        "old",
        Arc::new(AtomicUsize::new(0)),
    ))
    .await;
    create_app(&s).await;
    let url = s.auth.authorize_url().unwrap();
    s.auth
        .finish_authorize("c1", &state_of(&url))
        .await
        .unwrap();
    wait_until_renewal_is_in_flight(&s).await;
    let url2 = s.auth.authorize_url().unwrap();
    s.auth
        .finish_authorize("c2", &state_of(&url2))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(2000)).await;
    let tokens = stored(&s).tokens.unwrap();
    assert_eq!(
        tokens.access.expose(),
        "first-c2",
        "the late answer of the old renewal was dropped"
    );
    assert!(s.client.is_connected());
}

#[tokio::test]
async fn a_refused_renewal_of_an_old_connection_does_not_end_the_new_one() {
    // The old connection's renewal is refused; meanwhile a new sign-in replaced it.
    let handler: Handler = Box::new(|r| {
        let line = r.request_line.as_str();
        if line.starts_with("POST /app-manifests/") {
            return json(
                201,
                serde_json::json!({"slug": "s", "client_id": "Iv1.x", "client_secret": "cs"}),
            );
        }
        if line.starts_with("POST /login/oauth/access_token") {
            let body: serde_json::Value = serde_json::from_str(&r.body).unwrap_or_default();
            if body["grant_type"] == "refresh_token" {
                return json(200, serde_json::json!({"error": "bad_refresh_token"}))
                    .delayed(Duration::from_millis(1200));
            }
            let code = body["code"].as_str().unwrap_or("");
            // The first sign-in is short lived (renewal soon), the second is long lived.
            let life = if code == "c1" { 2 } else { 3600 };
            return json(
                200,
                serde_json::json!({"access_token": format!("t-{code}"), "expires_in": life, "refresh_token": format!("r-{code}")}),
            );
        }
        json(404, serde_json::json!({}))
    });
    let s = scene(handler).await;
    create_app(&s).await;
    let url = s.auth.authorize_url().unwrap();
    s.auth
        .finish_authorize("c1", &state_of(&url))
        .await
        .unwrap();
    wait_until_renewal_is_in_flight(&s).await;
    let url2 = s.auth.authorize_url().unwrap();
    s.auth
        .finish_authorize("c2", &state_of(&url2))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(1800)).await;
    assert!(
        s.auth.view().connected && s.client.is_connected(),
        "the new connection stands"
    );
    assert_eq!(stored(&s).tokens.unwrap().access.expose(), "t-c2");
}

#[tokio::test]
async fn disconnecting_revokes_the_token_at_github_and_a_failure_to_do_so_changes_nothing() {
    let revokes = Arc::new(AtomicUsize::new(0));
    let s = scene(slow_renewal(
        Duration::from_millis(10),
        "r",
        revokes.clone(),
    ))
    .await;
    create_app(&s).await;
    let url = s.auth.authorize_url().unwrap();
    s.auth
        .finish_authorize("c9", &state_of(&url))
        .await
        .unwrap();
    s.auth.disconnect().await.unwrap();
    assert_eq!(revokes.load(Ordering::SeqCst), 1);
    let call = s
        .server
        .recorded()
        .into_iter()
        .find(|r| {
            r.request_line
                .starts_with("DELETE /applications/Iv1.x/token")
        })
        .expect("a revocation");
    assert!(
        call.headers
            .get("authorization")
            .is_some_and(|h| h.starts_with("Basic ")),
        "the App authenticates itself"
    );
    let body: serde_json::Value = serde_json::from_str(&call.body).unwrap();
    assert_eq!(body["access_token"], "first-c9");
    assert!(!s.auth.view().connected);

    // A GitHub that refuses (or is down) does not stop the disconnection.
    let handler: Handler = Box::new(|r| {
        if r.request_line.starts_with("POST /app-manifests/") {
            return json(
                201,
                serde_json::json!({"slug": "s", "client_id": "Iv1.x", "client_secret": "cs"}),
            );
        }
        if r.request_line.starts_with("DELETE ") {
            return json(500, serde_json::json!({}));
        }
        if r.request_line.starts_with("POST /login/oauth/access_token") {
            return json(
                200,
                serde_json::json!({"access_token": "a", "expires_in": 3600, "refresh_token": "r"}),
            );
        }
        json(404, serde_json::json!({}))
    });
    let s = scene(handler).await;
    create_app(&s).await;
    connect(&s).await;
    s.auth.disconnect().await.unwrap();
    assert!(!s.auth.view().connected && stored(&s).tokens.is_none());
}

#[tokio::test]
async fn the_rights_to_write_are_asked_only_when_chosen() {
    let s = scene(github(Arc::new(AtomicUsize::new(0)), 3600)).await;
    let form = s.auth.manifest_form("x", None, true).unwrap();
    assert!(form.write);
    let m: serde_json::Value = serde_json::from_str(&form.manifest).unwrap();
    assert_eq!(
        m["default_permissions"],
        serde_json::json!({"metadata": "read", "actions": "read", "administration": "write", "contents": "write", "pull_requests": "write", "workflows": "write"}),
    );
}

#[tokio::test]
async fn an_answer_without_the_apps_identity_keeps_nothing() {
    let s = scene(Box::new(|_| {
        json(201, serde_json::json!({"slug": "half-an-app"}))
    }))
    .await;
    let form = s.auth.manifest_form("x", None, false).unwrap();
    let e = s
        .auth
        .finish_manifest("good-code", &form.state)
        .await
        .unwrap_err();
    assert!(!e.0.is_empty(), "{e}");
    assert!(s.auth.view().app_slug.is_none());
    assert!(
        reopen(&s).unwrap().view().app_slug.is_none(),
        "nothing stored"
    );
}

#[tokio::test]
async fn an_app_from_the_environment_or_with_a_bad_secret_is_not_typed_in() {
    let from_env = scene_with(
        github(Arc::new(AtomicUsize::new(0)), 3600),
        Duration::from_secs(600),
        Some(AppIdentity {
            client_id: "Iv1.env".to_string(),
            client_secret: Secret::new("env-secret".to_string()),
            slug: "env-app".to_string(),
        }),
    )
    .await;
    let e = from_env
        .auth
        .set_app_identity("Iv1.other", "other", "typed")
        .unwrap_err();
    assert!(e.0.contains("environment"), "{e}");

    let s = scene(github(Arc::new(AtomicUsize::new(0)), 3600)).await;
    for secret in ["", "   ", "a\u{7}b"] {
        let e = s
            .auth
            .set_app_identity("Iv1.typed", "typed", secret)
            .unwrap_err();
        assert!(e.0.contains("client secret"), "{secret:?}: {e}");
    }
    assert!(s.auth.view().app_slug.is_none());
}

#[tokio::test]
async fn a_sign_in_code_that_is_not_plain_is_not_sent_to_github() {
    let s = scene(github(Arc::new(AtomicUsize::new(0)), 3600)).await;
    create_app(&s).await;
    let asked = s.server.count();
    for code in ["", "../x", "a b", &"a".repeat(201)] {
        let url = s.auth.authorize_url().unwrap();
        let e = s
            .auth
            .finish_authorize(code, &state_of(&url))
            .await
            .unwrap_err();
        assert!(e.0.contains("not valid"), "{code:?}: {e}");
    }
    assert_eq!(s.server.count(), asked);
}

#[tokio::test]
async fn a_sign_in_answer_without_a_token_connects_nothing() {
    for (body, expected) in [
        ("{}", "GitHub refused the request"),
        (r#"{"access_token":""}"#, "holds no access token"),
        ("<html>", "not what the API documents"),
    ] {
        let s = scene(Box::new(move |r| {
            if r.request_line.starts_with("POST /app-manifests/") {
                json(
                    201,
                    serde_json::json!({"slug": "a", "client_id": "Iv1.a", "client_secret": "s"}),
                )
            } else {
                MockResponse::json(200, body)
            }
        }))
        .await;
        create_app(&s).await;
        let url = s.auth.authorize_url().unwrap();
        let e = s
            .auth
            .finish_authorize("good", &state_of(&url))
            .await
            .unwrap_err();
        assert!(e.0.contains(expected), "{expected}: {e}");
        assert!(!s.auth.view().connected && !s.client.is_connected());
    }
}
