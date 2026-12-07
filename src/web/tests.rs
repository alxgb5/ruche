use super::*;
use crate::repos::RepoCache;
use axum::body::{Body, to_bytes};
use tower::ServiceExt;

const PASSWORD: &str = "correct horse";
const HOST_VALUE: &str = "ruche.test";

pub(crate) fn settings() -> Settings {
    Settings {
        password: Some(Secret::new(PASSWORD.to_string())),
        cookie_secure: false,
        bind_loopback: true,
        trusted_proxies: Vec::new(),
        session_ttl: Duration::from_secs(3600),
        login_max_failures: 3,
        login_lock: Duration::from_secs(60),
        refresh: None,
        sse_keepalive: Duration::from_millis(200),
        sse_max_streams: 2,
        mode: Mode::Jit,
    }
}

fn app_with(settings: Settings) -> Router {
    router(AppState::new(settings, None, None))
}

fn addr(last: u8) -> SocketAddr {
    SocketAddr::from(([10, 0, 0, last], 4000))
}

struct Req {
    method: Method,
    uri: &'static str,
    origin: Option<String>,
    cookie: Option<String>,
    body: String,
    peer: SocketAddr,
    forwarded_for: Vec<String>,
    extra: Vec<(&'static str, String)>,
}

impl Req {
    fn get(uri: &'static str) -> Req {
        Req {
            method: Method::GET,
            uri,
            origin: None,
            cookie: None,
            body: String::new(),
            peer: addr(1),
            forwarded_for: Vec::new(),
            extra: Vec::new(),
        }
    }
    fn post(uri: &'static str, body: &str) -> Req {
        Req {
            method: Method::POST,
            uri,
            origin: Some(format!("http://{HOST_VALUE}")),
            cookie: None,
            body: body.to_string(),
            peer: addr(1),
            forwarded_for: Vec::new(),
            extra: Vec::new(),
        }
    }
    fn cookie(mut self, c: &str) -> Req {
        self.cookie = Some(c.to_string());
        self
    }
    fn origin(mut self, o: Option<&str>) -> Req {
        self.origin = o.map(String::from);
        self
    }
    fn header(mut self, name: &'static str, value: &str) -> Req {
        self.extra.push((name, value.to_string()));
        self
    }
    fn forwarded(mut self, value: &str) -> Req {
        self.forwarded_for.push(value.to_string());
        self
    }
    fn from(mut self, last: u8) -> Req {
        self.peer = addr(last);
        self
    }
    fn build(self) -> Request<Body> {
        let mut b = Request::builder()
            .method(self.method)
            .uri(self.uri)
            .header(HOST, HOST_VALUE)
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded");
        if let Some(o) = self.origin {
            b = b.header(ORIGIN, o);
        }
        if let Some(c) = self.cookie {
            b = b.header(COOKIE, c);
        }
        for f in self.forwarded_for {
            b = b.header("x-forwarded-for", f);
        }
        for (name, value) in self.extra {
            b = b.header(name, value);
        }
        let mut req = b.body(Body::from(self.body)).unwrap();
        req.extensions_mut().insert(ConnectInfo(self.peer));
        req
    }
}

async fn send(app: &Router, req: Req) -> Response {
    app.clone().oneshot(req.build()).await.unwrap()
}

async fn text(resp: Response) -> String {
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn header<'a>(resp: &'a Response, name: &str) -> Option<&'a str> {
    resp.headers().get(name).and_then(|v| v.to_str().ok())
}

/// Logs in and returns the cookie pair to send back.
pub(crate) async fn login(app: &Router) -> String {
    let resp = send(
        app,
        Req::post("/login", &format!("password={}", "correct+horse")),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let set = header(&resp, "set-cookie").unwrap().to_string();
    set.split(';').next().unwrap().to_string()
}

pub(crate) fn csrf_in(html: &str) -> String {
    let marker = "name=\"csrf\" value=\"";
    let start = html.find(marker).expect("csrf field") + marker.len();
    html[start..].split('"').next().unwrap().to_string()
}

#[tokio::test]
async fn health_is_public_and_carries_security_headers() {
    let app = app_with(settings());
    let resp = send(&app, Req::get("/health")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(header(&resp, "content-security-policy"), Some(CSP));
    assert_eq!(header(&resp, "x-content-type-options"), Some("nosniff"));
    assert_eq!(header(&resp, "referrer-policy"), Some("same-origin"));
    assert_eq!(header(&resp, "cache-control"), Some("no-store"));
    assert_eq!(text(resp).await, "ok");
}

#[tokio::test]
async fn csp_forbids_everything_from_outside() {
    assert!(CSP.contains("default-src 'self'"));
    assert!(CSP.contains("frame-ancestors 'none'"));
    assert!(!CSP.contains("unsafe-inline"));
    assert!(!CSP.contains("http"));
}

#[tokio::test]
async fn unknown_route_has_security_headers_too() {
    let app = app_with(settings());
    let resp = send(&app, Req::get("/nope")).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    assert!(header(&resp, "content-security-policy").is_some());
}

#[tokio::test]
async fn stylesheet_is_served_from_the_binary() {
    let app = app_with(settings());
    let resp = send(&app, Req::get("/static/app.css")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        header(&resp, "content-type")
            .unwrap()
            .starts_with("text/css")
    );
}

#[tokio::test]
async fn dashboard_requires_a_session() {
    let app = app_with(settings());
    let resp = send(&app, Req::get("/")).await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    assert_eq!(header(&resp, "location"), Some("/login"));
    let resp = send(&app, Req::get("/").cookie("ruche_session=forged")).await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn login_page_renders_a_form_without_inline_script() {
    let app = app_with(settings());
    let resp = send(&app, Req::get("/login")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let html = text(resp).await;
    assert!(html.contains("type=\"password\""));
    // The theme script only, from this site: no inline script, nothing else.
    assert_eq!(html.matches("<script").count(), 1);
    assert!(html.contains("<script src=\"/static/theme.js\"></script>"));
}

#[tokio::test]
async fn the_theme_script_is_served_without_a_session() {
    let app = app_with(settings());
    let resp = send(&app, Req::get("/static/theme.js")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        header(&resp, "content-type")
            .unwrap()
            .starts_with("text/javascript")
    );
}

/// The theme blocks of the stylesheet: (theme, dark, variables).
fn theme_blocks(css: &str) -> Vec<(String, bool, std::collections::HashMap<String, String>)> {
    let mut text = String::new();
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        text.push_str(&rest[..start]);
        rest = &rest[start + rest[start..].find("*/").expect("closed comment") + 2..];
    }
    text.push_str(rest);
    let (mut blocks, mut open, mut buffer) = (Vec::new(), Vec::<String>::new(), String::new());
    for c in text.chars() {
        match c {
            '{' => {
                open.push(buffer.trim().to_string());
                buffer.clear();
            }
            '}' => {
                let selector = open.pop().expect("balanced braces");
                let theme = selector.strip_prefix(":root").map(|s| {
                    s.trim_start_matches("[data-theme=\"")
                        .trim_end_matches("\"]")
                });
                if let Some(theme) = theme {
                    let vars = buffer
                        .split(';')
                        .filter_map(|d| d.trim().strip_prefix("--")?.split_once(':'))
                        .map(|(k, v)| (k.to_string(), v.trim().to_string()))
                        .collect();
                    let dark = open
                        .iter()
                        .any(|s| s.contains("prefers-color-scheme: dark"));
                    blocks.push((theme.to_string(), dark, vars));
                }
                buffer.clear();
            }
            _ => buffer.push(c),
        }
    }
    blocks
}

/// Relative luminance of `#rrggbb` (WCAG).
fn luminance(colour: &str) -> f64 {
    let hex = colour.strip_prefix('#').expect("a hex colour");
    assert_eq!(hex.len(), 6, "an opaque colour: {colour}");
    let part = |i: usize| {
        let c = f64::from(u8::from_str_radix(&hex[i..i + 2], 16).unwrap()) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * part(0) + 0.7152 * part(2) + 0.0722 * part(4)
}

#[test]
fn every_theme_is_defined_and_readable_in_light_and_dark() {
    let blocks = theme_blocks(include_str!("../../assets/app.css"));
    let find = |theme: &str, dark: bool| {
        blocks
            .iter()
            .find(|(t, d, _)| t == theme && *d == dark)
            .map(|(_, _, v)| v.clone())
    };
    // Text on its background: 4.5 to 1; states seen under the pointer: 3 to 1.
    let pairs: [(&str, &str, f64); 20] = [
        ("fg", "bg", 4.5),
        ("fg", "card", 4.5),
        ("fg", "bg-subtle", 4.5),
        ("fg", "btn-bg", 4.5),
        ("fg", "btn-hover", 4.5),
        ("fg", "danger-bg", 4.5),
        ("fg-muted", "bg", 4.5),
        ("fg-muted", "card", 4.5),
        ("fg-muted", "bg-subtle", 4.5),
        ("link", "bg", 4.5),
        ("link", "card", 4.5),
        ("link", "bg-subtle", 4.5),
        ("header-fg", "header-bg", 4.5),
        ("primary-fg", "primary", 4.5),
        ("primary-fg", "primary-hover", 3.0),
        ("danger", "btn-bg", 4.0),
        ("danger-fg", "danger", 3.0),
        // Found lines of an output, and the badges of finished jobs.
        ("fg", "warn-bg", 4.5),
        ("danger", "card", 4.0),
        ("ok", "card", 4.0),
    ];
    // The default is dark: another theme that left a colour out would take a dark one in daylight.
    let default = find("", false).unwrap();
    for (theme, name) in pages::THEMES {
        let own = find(theme, false).unwrap_or_default();
        for key in default.keys().filter(|k| *k != "font" && *k != "mono") {
            assert!(own.contains_key(key), "{name} does not set --{key}");
        }
    }
    for (theme, name) in pages::THEMES {
        assert!(find(theme, false).is_some(), "{name} has no block");
        for dark in [false, true] {
            // As the browser cascades: the default, its dark half, the theme, its dark half.
            let mut vars = find("", false).unwrap();
            if dark {
                vars.extend(find("", true).unwrap_or_default());
            }
            if !theme.is_empty() {
                vars.extend(find(theme, false).unwrap());
                if dark {
                    vars.extend(find(theme, true).unwrap_or_default());
                }
            }
            for (front, back, least) in pairs {
                let (a, b) = (luminance(&vars[front]), luminance(&vars[back]));
                let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                assert!(
                    ratio >= least,
                    "{name} (dark: {dark}): {front} on {back} is {ratio:.2}, under {least}"
                );
            }
        }
    }
}

#[tokio::test]
async fn wrong_password_is_refused_without_a_cookie() {
    let app = app_with(settings());
    let resp = send(&app, Req::post("/login", "password=nope")).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert!(header(&resp, "set-cookie").is_none());
    let html = text(resp).await;
    assert!(!html.contains("nope"), "the attempt must not be echoed");
}

#[tokio::test]
async fn right_password_starts_a_hardened_session() {
    let app = app_with(settings());
    let resp = send(&app, Req::post("/login", "password=correct+horse")).await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    assert_eq!(header(&resp, "location"), Some("/"));
    let cookie = header(&resp, "set-cookie").unwrap();
    assert!(cookie.contains("HttpOnly"));
    assert!(cookie.contains("SameSite=Strict"));
    assert!(cookie.contains("Path=/"));
    assert!(!cookie.contains("Secure"));
    assert!(!cookie.contains(PASSWORD));
}

#[tokio::test]
async fn secure_flag_follows_the_configuration() {
    let mut s = settings();
    s.cookie_secure = true;
    let app = app_with(s);
    let resp = send(&app, Req::post("/login", "password=correct+horse")).await;
    assert!(header(&resp, "set-cookie").unwrap().contains("; Secure"));
}

#[tokio::test]
async fn dashboard_shows_after_login_with_a_csrf_token() {
    let app = app_with(settings());
    let cookie = login(&app).await;
    let resp = send(&app, Req::get("/").cookie(&cookie)).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let html = text(resp).await;
    assert!(html.contains("Sign out"));
    assert_eq!(csrf_in(&html).len(), 64);
    assert!(!html.contains(PASSWORD));
}

#[tokio::test]
async fn login_page_redirects_when_already_signed_in() {
    let app = app_with(settings());
    let cookie = login(&app).await;
    let resp = send(&app, Req::get("/login").cookie(&cookie)).await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn state_changing_requests_need_a_matching_origin() {
    let app = app_with(settings());
    for origin in [
        None,
        Some("http://evil.test"),
        Some("http://ruche.test.evil.test"),
        Some("garbage"),
    ] {
        let resp = send(
            &app,
            Req::post("/login", "password=correct+horse").origin(origin),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "origin {origin:?}");
        assert!(header(&resp, "set-cookie").is_none());
        assert!(header(&resp, "content-security-policy").is_some());
    }
}

#[tokio::test]
async fn a_browser_that_sends_origin_null_is_accepted_only_when_it_says_the_request_is_from_this_site()
 {
    // What a browser sends with a form post when the referrer policy hides the referrer.
    let app = app_with(settings());
    let body = "password=correct+horse";
    let ok = send(
        &app,
        Req::post("/login", body)
            .origin(Some("null"))
            .header("sec-fetch-site", "same-origin"),
    )
    .await;
    assert_eq!(ok.status(), StatusCode::SEE_OTHER);
    for (origin, site) in [
        (Some("null"), None),
        (Some("null"), Some("cross-site")),
        (Some("null"), Some("same-site")),
        (None, Some("cross-site")),
        // An explicit foreign Origin wins over the header.
        (Some("http://evil.test"), Some("same-origin")),
    ] {
        let mut req = Req::post("/login", body).origin(origin);
        if let Some(site) = site {
            req = req.header("sec-fetch-site", site);
        }
        let resp = send(&app, req).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{origin:?} {site:?}");
    }
    // No Origin at all but the browser says same-origin: accepted.
    let resp = send(
        &app,
        Req::post("/login", body)
            .origin(None)
            .header("sec-fetch-site", "same-origin"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn the_referrer_policy_lets_the_browser_send_its_origin_to_this_site_only() {
    let app = app_with(settings());
    let resp = send(&app, Req::get("/health")).await;
    assert_eq!(header(&resp, "referrer-policy"), Some("same-origin"));
}

#[tokio::test]
async fn logout_needs_the_csrf_token() {
    let app = app_with(settings());
    let cookie = login(&app).await;
    let html = text(send(&app, Req::get("/").cookie(&cookie)).await).await;
    let csrf = csrf_in(&html);

    let resp = send(&app, Req::post("/logout", "csrf=wrong").cookie(&cookie)).await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    let still = send(&app, Req::get("/").cookie(&cookie)).await;
    assert_eq!(
        still.status(),
        StatusCode::OK,
        "session must survive a bad token"
    );

    let resp = send(
        &app,
        Req::post("/logout", &format!("csrf={csrf}")).cookie(&cookie),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    assert!(header(&resp, "set-cookie").unwrap().contains("Max-Age=0"));
    let after = send(&app, Req::get("/").cookie(&cookie)).await;
    assert_eq!(
        after.status(),
        StatusCode::SEE_OTHER,
        "session must be gone"
    );
}

#[tokio::test]
async fn session_of_one_user_does_not_give_the_csrf_of_another() {
    let app = app_with(settings());
    let c1 = login(&app).await;
    let c2 = login(&app).await;
    assert_ne!(c1, c2);
    let t1 = csrf_in(&text(send(&app, Req::get("/").cookie(&c1)).await).await);
    let resp = send(
        &app,
        Req::post("/logout", &format!("csrf={t1}")).cookie(&c2),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn repeated_failures_slow_the_source_down_but_not_others() {
    let app = app_with(settings());
    for _ in 0..3 {
        let resp = send(&app, Req::post("/login", "password=bad").from(7)).await;
        assert!(matches!(
            resp.status(),
            StatusCode::UNAUTHORIZED | StatusCode::TOO_MANY_REQUESTS
        ));
    }
    let blocked = send(&app, Req::post("/login", "password=correct+horse").from(7)).await;
    assert_eq!(blocked.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(
        header(&blocked, "retry-after")
            .unwrap()
            .parse::<u64>()
            .unwrap()
            >= 1
    );
    assert!(header(&blocked, "set-cookie").is_none());

    let other = send(&app, Req::post("/login", "password=correct+horse").from(8)).await;
    assert_eq!(other.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn get_requests_never_change_state() {
    let app = app_with(settings());
    let resp = send(&app, Req::get("/logout")).await;
    assert_eq!(resp.status(), StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn real_server_answers_and_stops_gracefully() {
    use std::io::{Read, Write};
    let state = AppState::new(settings(), None, None);
    let listener = bind(SocketAddr::from(([127, 0, 0, 1], 0))).await.unwrap();
    let local = listener.local_addr().unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(serve(listener, state, async {
        let _ = rx.await;
    }));
    let client = tokio::task::spawn_blocking(move || {
        let mut s = std::net::TcpStream::connect(local).unwrap();
        s.write_all(b"GET /health HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
            .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    });
    let reply = client.await.unwrap();
    assert!(reply.starts_with("HTTP/1.1 200"));
    assert!(reply.to_lowercase().contains("content-security-policy"));
    tx.send(()).unwrap();
    server.await.unwrap().unwrap();
}

fn bad_login(from: u8, forwarded: Option<&str>) -> Req {
    let r = Req::post("/login", "password=bad").from(from);
    match forwarded {
        Some(f) => r.forwarded(f),
        None => r,
    }
}

#[tokio::test]
async fn forwarded_for_is_ignored_when_the_peer_is_not_a_trusted_proxy() {
    let app = app_with(settings());
    for i in 0..3 {
        let fake = format!("192.0.2.{i}");
        send(&app, bad_login(5, Some(&fake))).await;
    }
    // Same peer, a new forged address: still blocked, the header is not believed.
    let resp = send(&app, bad_login(5, Some("192.0.2.99"))).await;
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn behind_a_trusted_proxy_each_client_has_its_own_counter() {
    let mut s = settings();
    s.trusted_proxies = vec![addr(1).ip()];
    let app = app_with(s);
    // Three failures from client A through the proxy (peer 1). A forged first entry is ignored,
    // only the last address, appended by the proxy, counts.
    for _ in 0..3 {
        send(&app, bad_login(1, Some("198.51.100.200, 192.0.2.10"))).await;
    }
    let a = send(
        &app,
        Req::post("/login", "password=correct+horse")
            .from(1)
            .forwarded("198.51.100.201, 192.0.2.10"),
    )
    .await;
    assert_eq!(
        a.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "client A is blocked"
    );
    let b = send(
        &app,
        Req::post("/login", "password=correct+horse")
            .from(1)
            .forwarded("192.0.2.11"),
    )
    .await;
    assert_eq!(b.status(), StatusCode::SEE_OTHER, "client B is not");
    let plain = send(&app, Req::post("/login", "password=correct+horse").from(1)).await;
    assert_eq!(
        plain.status(),
        StatusCode::SEE_OTHER,
        "no header: the proxy itself, not blocked"
    );
}

#[tokio::test]
async fn garbage_forwarded_for_falls_back_to_the_peer() {
    let mut s = settings();
    s.trusted_proxies = vec![addr(1).ip()];
    let app = app_with(s);
    for _ in 0..3 {
        send(&app, bad_login(1, Some("not an address"))).await;
    }
    let resp = send(&app, bad_login(1, None)).await;
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn throttling_survives_a_poisoned_lock() {
    let state = AppState::new(settings(), None, None);
    let poisoner = state.clone();
    let result = std::thread::spawn(move || {
        let _guard = poisoner.throttle.lock().unwrap();
        panic!("poison the throttle on purpose");
    })
    .join();
    assert!(result.is_err());
    assert!(state.throttle.is_poisoned());
    let app = router(state);
    for _ in 0..3 {
        send(&app, bad_login(7, None)).await;
    }
    let resp = send(&app, bad_login(7, None)).await;
    assert_eq!(
        resp.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "limit still applies"
    );
    let ok = send(&app, Req::post("/login", "password=correct+horse").from(8)).await;
    assert_eq!(
        ok.status(),
        StatusCode::SEE_OTHER,
        "other sources still work"
    );
}

#[tokio::test]
async fn only_the_last_forwarded_for_line_counts() {
    let mut s = settings();
    s.trusted_proxies = vec![addr(1).ip()];
    let app = app_with(s);
    // The client sent the first line, the proxy added the second one.
    let line = |ip: &str| {
        Req::post("/login", "password=bad")
            .from(1)
            .forwarded("192.0.2.200")
            .forwarded(ip)
    };
    for _ in 0..3 {
        send(&app, line("192.0.2.10")).await;
    }
    let blocked = send(
        &app,
        Req::post("/login", "password=correct+horse")
            .from(1)
            .forwarded("192.0.2.201")
            .forwarded("192.0.2.10"),
    )
    .await;
    assert_eq!(
        blocked.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "same proxy-added address, blocked"
    );
    let other = send(
        &app,
        Req::post("/login", "password=correct+horse")
            .from(1)
            .forwarded("192.0.2.10")
            .forwarded("192.0.2.11"),
    )
    .await;
    assert_eq!(
        other.status(),
        StatusCode::SEE_OTHER,
        "a client line naming a blocked address does not count"
    );
}

mod repo_list {
    use super::*;
    use crate::github::{Client, Settings as GithubSettings};
    use crate::testutil::{MockResponse, MockServer};

    const REPOS: &str = r#"[
        {"full_name":"o/open","private":false,"archived":false,"fork":false,"permissions":{"admin":true}},
        {"full_name":"o/secret-one","private":true,"archived":false,"fork":true,"permissions":{"admin":false}},
        {"full_name":"o/old","private":false,"archived":true,"fork":false,"permissions":{"admin":true}}
    ]"#;

    fn app_for(url: &str) -> Router {
        let client = Client::new(GithubSettings {
            api_url: url.to_string(),
            api_version: "2022-11-28".to_string(),
            token: Secret::new("tok-dashboard-test".to_string()),
            timeout: Duration::from_secs(5),
            user_agent: "ruche-test/0".to_string(),
        })
        .unwrap();
        let cache = RepoCache::new(Arc::new(client), Duration::from_secs(3600));
        router(AppState::new(settings(), Some(Arc::new(cache)), None))
    }

    #[tokio::test]
    async fn dashboard_lists_the_repositories_from_the_cache() {
        let server = MockServer::start(|_| MockResponse::json(200, REPOS)).await;
        let app = app_for(&server.url());
        let cookie = login(&app).await;
        for _ in 0..2 {
            let html = text(send(&app, Req::get("/repositories").cookie(&cookie)).await).await;
            assert!(
                html.contains("o/open") && html.contains("o/secret-one") && html.contains("o/old")
            );
            assert!(html.contains("3 repositories, 1 where runners can be connected"));
            assert!(html.contains("can be connected"));
            assert!(html.contains("needs admin rights"));
            assert!(html.contains("private") && html.contains("fork") && html.contains("archived"));
            assert!(!html.contains("tok-dashboard-test"));
        }
        assert_eq!(server.count(), 1, "the second visit is served from memory");
    }

    #[tokio::test]
    async fn api_error_text_is_escaped_and_kept_away_from_secrets() {
        let server = MockServer::start(|r| {
            let echoed = r.headers.get("authorization").cloned().unwrap_or_default();
            MockResponse::json(
                500,
                &format!(r#"{{"message":"<script>alert(1)</script> {echoed}"}}"#),
            )
        })
        .await;
        let app = app_for(&server.url());
        let cookie = login(&app).await;
        let html = text(send(&app, Req::get("/repositories").cookie(&cookie)).await).await;
        assert!(html.contains("&lt;script&gt;"));
        assert!(!html.contains("<script>alert"));
        assert!(!html.contains("tok-dashboard-test"));
        assert!(html.contains("The list may be out of date"));
    }

    #[tokio::test]
    async fn refresh_needs_a_session_and_the_csrf_token() {
        let server = MockServer::start(|_| MockResponse::json(200, REPOS)).await;
        let app = app_for(&server.url());

        let anonymous = send(&app, Req::post("/repos/refresh", "csrf=whatever")).await;
        assert_eq!(anonymous.status(), StatusCode::SEE_OTHER);
        assert_eq!(header(&anonymous, "location"), Some("/login"));
        assert_eq!(server.count(), 0, "no GitHub call without a session");

        let cookie = login(&app).await;
        let html = text(send(&app, Req::get("/").cookie(&cookie)).await).await;
        let csrf = csrf_in(&html);
        assert_eq!(server.count(), 1);

        let wrong = send(
            &app,
            Req::post("/repos/refresh", "csrf=wrong").cookie(&cookie),
        )
        .await;
        assert_eq!(wrong.status(), StatusCode::FORBIDDEN);
        assert_eq!(server.count(), 1);

        let no_origin = send(
            &app,
            Req::post("/repos/refresh", &format!("csrf={csrf}"))
                .cookie(&cookie)
                .origin(None),
        )
        .await;
        assert_eq!(no_origin.status(), StatusCode::FORBIDDEN);
        assert_eq!(server.count(), 1);

        let ok = send(
            &app,
            Req::post("/repos/refresh", &format!("csrf={csrf}")).cookie(&cookie),
        )
        .await;
        assert_eq!(ok.status(), StatusCode::SEE_OTHER);
        assert_eq!(header(&ok, "location"), Some("/repositories"));
        assert_eq!(server.count(), 2, "an explicit refresh asks GitHub again");
    }

    #[tokio::test]
    async fn the_search_and_filters_stay_outside_what_a_live_update_replaces() {
        let server = MockServer::start(|_| MockResponse::json(200, REPOS)).await;
        let app = app_for(&server.url());
        let cookie = login(&app).await;
        let page = text(send(&app, Req::get("/repositories").cookie(&cookie)).await).await;
        let filters = page.find("id=\"repo-filters\"").expect("filters");
        let live = page.find("id=\"live\"").expect("live part");
        let list = page.find("id=\"repo-list\"").expect("list");
        assert!(filters < live && live < list, "{page}");
        assert!(page.contains("id=\"repo-search\"") && page.contains("id=\"repo-visibility\""));
        // Hidden until the script shows them; nothing inline (the policy forbids it).
        assert!(page.contains("class=\"filters\" hidden"), "{page}");
        assert!(!page.contains(" style=") && !page.contains(" oninput="));
        assert!(page.contains("data-repo=\"o/secret-one\" data-visibility=\"private\""));

        let uri = "/live?view=repositories";
        let fragment = text(send(&app, Req::get(uri).cookie(&cookie)).await).await;
        assert!(fragment.contains("id=\"repo-list\""), "{fragment}");
        assert!(!fragment.contains("repo-filters"), "{fragment}");
        let unknown = send(&app, Req::get("/live?view=nope").cookie(&cookie)).await;
        assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn dashboard_without_github_access_says_so() {
        let app = app_with(settings());
        let cookie = login(&app).await;
        let html = text(send(&app, Req::get("/repositories").cookie(&cookie)).await).await;
        assert!(html.contains("GitHub access is not configured"));
    }

    #[tokio::test]
    async fn first_page_is_fast_once_the_list_is_cached() {
        let server = MockServer::start(|_| MockResponse::json(200, REPOS)).await;
        let app = app_for(&server.url());
        let cookie = login(&app).await;
        send(&app, Req::get("/").cookie(&cookie)).await; // fills the cache
        let started = std::time::Instant::now();
        let resp = send(&app, Req::get("/").cookie(&cookie)).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(started.elapsed() < Duration::from_millis(100));
    }
}

mod runner_routes {
    use super::*;
    use crate::config::{Sandbox, SandboxKind};
    use crate::github::{Client, Settings as GithubSettings};
    use crate::runners::{
        Manager, Phase, RecentJob, RepoView, Settings as RunnerSettings, SlotView,
    };
    use crate::testutil::{MockResponse, MockServer, TempDir};
    use std::collections::HashMap;
    use std::path::PathBuf;

    const REPOS: &str = r#"[
        {"full_name":"o/r","private":true,"archived":false,"permissions":{"admin":true}},
        {"full_name":"o/old","private":true,"archived":true,"permissions":{"admin":true}},
        {"full_name":"o/other","private":true,"archived":false,"permissions":{"admin":false}}
    ]"#;

    struct Env {
        _t: TempDir,
        _server: MockServer,
        manager: Arc<Manager>,
        app: Router,
    }

    /// A manager that never starts a process (no idle runner wanted, no queued job).
    async fn env(refresh: Option<Duration>) -> Env {
        env_in(refresh, false).await
    }

    async fn env_in(refresh: Option<Duration>, persistent: bool) -> Env {
        let t = TempDir::new();
        t.file("runner/.runner", "{}");
        let server = MockServer::start(|r| {
            if r.request_line.starts_with("GET /user/repos") {
                MockResponse::json(200, REPOS)
            } else if r.request_line.contains("/actions/runs?status=") {
                MockResponse::json(200, r#"{"workflow_runs":[]}"#)
            } else if r.request_line.contains("/actions/runners") {
                MockResponse::json(200, r#"{"runners":[]}"#)
            } else {
                MockResponse::json(404, r#"{"message":"Not Found"}"#)
            }
        })
        .await;
        let client = Arc::new(
            Client::new(GithubSettings {
                api_url: server.url(),
                api_version: "2022-11-28".to_string(),
                token: Secret::new("tok-routes-test".to_string()),
                timeout: Duration::from_secs(5),
                user_agent: "ruche-test/0".to_string(),
            })
            .unwrap(),
        );
        let repos = Arc::new(RepoCache::new(client.clone(), Duration::from_secs(3600)));
        let runner_dir = t.dir("runner");
        t.file("runner/bin/Runner.Listener", "#!/bin/sh\n");
        let settings_for_runners = RunnerSettings {
            persistent,
            data_dir: t.dir("data"),
            runner_dir,
            entrypoint: PathBuf::from("bin/Runner.Listener"),
            args: vec![],
            check_args: vec![],
            api_url: None,
            name_prefix: "web-".to_string(),
            labels: vec!["self-hosted".to_string()],
            group_id: 1,
            idle: 0,
            max_jobs: 2,
            poll_interval: Duration::from_millis(100),
            grace: Duration::from_secs(1),
            backoff_min: Duration::from_millis(100),
            backoff_max: Duration::from_secs(1),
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
        };
        let manager = Manager::start(settings_for_runners, Some(client), Some(repos.clone()))
            .await
            .unwrap();
        let mut s = settings();
        s.refresh = refresh;
        let app = router(AppState::new(s, Some(repos), Some(manager.clone())));
        Env {
            _t: t,
            _server: server,
            manager,
            app,
        }
    }

    async fn dashboard(e: &Env, cookie: &str) -> String {
        text(send(&e.app, Req::get("/").cookie(cookie)).await).await
    }

    async fn get(e: &Env, cookie: &str, uri: &'static str) -> String {
        text(send(&e.app, Req::get(uri).cookie(cookie)).await).await
    }

    #[tokio::test]
    async fn the_dashboard_loads_its_own_scripts_and_no_inline_script() {
        let e = env(None).await;
        let cookie = login(&e.app).await;
        let html = dashboard(&e, &cookie).await;
        assert!(
            html.contains("src=\"/static/htmx.min.js\"") && html.contains("src=\"/static/app.js\"")
        );
        assert!(
            html.contains("hx-get=\"/live?view=overview\"")
                && html.contains("ruche:changed from:body")
        );
        assert!(html.contains("name=\"htmx-config\"") && html.contains("allowEval&quot;:false"));
        let inline = html
            .match_indices("<script")
            .any(|(i, _)| !html[i..].starts_with("<script src="));
        assert!(!inline, "no inline script (the policy forbids it)");
        for (path, start) in [
            ("/static/htmx.min.js", "var htmx="),
            ("/static/app.js", "// Live"),
        ] {
            let resp = send(&e.app, Req::get(path)).await;
            assert_eq!(resp.status(), StatusCode::OK);
            assert!(
                header(&resp, "content-type")
                    .unwrap()
                    .starts_with("text/javascript")
            );
            assert!(text(resp).await.starts_with(start), "{path}");
        }
    }

    #[tokio::test]
    async fn fragments_answer_401_without_a_session_and_never_the_login_page() {
        let e = env(None).await;
        for uri in [
            "/live",
            "/live?view=jobs",
            "/events",
            "/slots/x/logs",
            "/api/v1/status",
        ] {
            let resp = send(&e.app, Req::get(uri)).await;
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{uri}");
            assert!(!text(resp).await.contains("<form"), "{uri}");
        }
    }

    #[tokio::test]
    async fn a_connected_repository_gets_a_card_above_and_leaves_the_list() {
        let e = env(None).await;
        let cookie = login(&e.app).await;
        let page = dashboard(&e, &cookie).await; // the list is read once
        assert!(page.contains("No repository is connected yet."), "{page}");
        assert!(!page.contains("id=\"running\""), "nothing can run yet");
        e.manager.connect("o/r").await.unwrap();
        let page = dashboard(&e, &cookie).await;
        let at = |what: &str| page.find(what).unwrap_or_else(|| panic!("{what}: {page}"));
        assert!(at("id=\"running\"") < at("id=\"connected\""));
        assert!(at("id=\"connected\"") < at("data-connected=\"o/r\""));
        assert!(page.contains("No job is running."));
        let list = get(&e, &cookie, "/repositories").await;
        assert!(!list.contains("data-repo=\"o/r\""), "{list}");
        assert!(list.contains("data-repo=\"o/other\""));
    }

    fn live_of(runners: &[RepoView]) -> String {
        live_with(runners, Some(4), None)
    }

    fn live_with(
        runners: &[RepoView],
        max_jobs: Option<u32>,
        memory_hold: Option<(u64, u64)>,
    ) -> String {
        pages::overview(&pages::Live {
            csrf: "c",
            mode: Mode::Jit,
            web_url: None,
            recent: None,
            max_jobs,
            idle_runners: 1,
            memory_hold,
            repos: None,
            runners: Some(runners),
            persistent: None,
            watch: None,
            update: None,
            github: None,
            suggested_name: "n",
            getting_started: &[],
            runtime_problem: None,
            newer: None,
        })
        .into_string()
    }

    #[test]
    fn running_jobs_come_first_and_their_names_are_escaped() {
        let slot = |id: &str, phase, job: Option<&str>| SlotView {
            id: id.to_string(),
            phase,
            age: Duration::from_secs(65),
            pid: None,
            job: job.map(str::to_string),
        };
        let repo = |name: &str, slots, error: Option<&str>| RepoView {
            name: name.to_string(),
            slots,
            error: error.map(str::to_string),
            retry_in: None,
            queued: 0,
            queue_error: None,
        };
        let html = live_of(&[
            repo("o/a-idle", vec![slot("1", Phase::Idle, None)], None),
            repo("o/b-broken", vec![], Some("refused")),
            repo(
                "o/c-works",
                vec![slot("2", Phase::Busy, Some("<b>build</b>"))],
                None,
            ),
        ]);
        let at = |what: &str| html.find(what).unwrap_or_else(|| panic!("{what}: {html}"));
        assert!(html.contains("&lt;b&gt;build&lt;/b&gt;") && !html.contains("<b>build"));
        let running = &html[at("id=\"running\"")..at("id=\"connected\"")];
        assert!(running.contains("o/c-works") && !running.contains("o/a-idle"));
        assert!(running.contains("/jobs?runner=2") && running.contains("Stop the job and restart"));
        assert!(running.contains("data-age=\"65\">1 min<"), "{running}");
        let card = |name: &str| at(&format!("data-connected=\"{name}\""));
        assert!(card("o/c-works") < card("o/b-broken") && card("o/b-broken") < card("o/a-idle"));
    }

    #[test]
    fn a_repository_without_a_runner_says_why() {
        let slot = |phase| SlotView {
            id: "1".to_string(),
            phase,
            age: Duration::ZERO,
            pid: None,
            job: None,
        };
        let repo = |name: &str, slots, queued| RepoView {
            name: name.to_string(),
            slots,
            error: None,
            retry_in: None,
            queued,
            queue_error: None,
        };
        let full = [
            repo("o/a", vec![slot(Phase::Busy)], 0),
            repo("o/b", vec![], 2),
        ];
        let html = live_with(&full, Some(1), None);
        assert!(
            html.contains("2 jobs wait. All runner slots are taken (1 of 1, 1 running a job). A runner starts when a job ends."),
            "{html}"
        );
        assert!(html.contains(">1 of 1<"), "{html}");
        // Nothing waits, but nothing is idle either: no slot can be handed over.
        let busy = [
            repo("o/a", vec![slot(Phase::Busy)], 0),
            repo("o/b", vec![], 0),
        ];
        let html = live_with(&busy, Some(1), None);
        assert!(
            html.contains("(1 of 1, 1 running a job). A runner starts when a job ends."),
            "{html}"
        );
        let idle = [
            repo("o/a", vec![slot(Phase::Idle)], 0),
            repo("o/b", vec![], 0),
        ];
        let html = live_with(&idle, Some(1), None);
        assert!(
            html.contains("A queued job of this repository takes the slot of an idle runner."),
            "{html}"
        );
        let html = live_with(&full, None, Some((500, 1000)));
        assert!(
            html.contains("2 jobs wait. No new runner: 500 MB of memory available, under the 1000 MB of the memory guard."),
            "{html}"
        );
        assert!(html.contains("1 (no limit)"), "{html}");
        let mut unread = repo("o/c", vec![], 0);
        unread.queue_error = Some("<refused>".to_string());
        let html = live_with(&[unread], None, None);
        assert!(
            html.contains("Ruche cannot read the job queue of this repository"),
            "{html}"
        );
        assert!(!html.contains("<refused>"), "{html}");
    }

    #[tokio::test]
    async fn the_live_part_follows_the_state() {
        let e = env(None).await;
        let cookie = login(&e.app).await;
        let before = get(&e, &cookie, "/live?view=repositories").await;
        assert!(
            before.contains("/repos/o/r/connect") && !before.contains("<html"),
            "a fragment"
        );
        let csrf = csrf_in(&before);
        e.manager.connect("o/r").await.unwrap();
        let after = text(send(&e.app, Req::get("/live").cookie(&cookie)).await).await;
        assert!(after.contains("Connected, no runner yet."), "{after}");
        assert_eq!(csrf_in(&after), csrf);
    }

    #[tokio::test]
    async fn what_the_runner_updater_did_is_shown_and_reported() {
        let e = env(None).await;
        let cookie = login(&e.app).await;
        let none = text(send(&e.app, Req::get("/live").cookie(&cookie)).await).await;
        assert!(
            !none.contains("Runner program"),
            "nothing before the first check"
        );
        e.manager
            .set_update("update failed: <b>boom</b>".to_string(), true);
        let html = text(send(&e.app, Req::get("/live").cookie(&cookie)).await).await;
        assert!(
            html.contains("Runner program: update failed: &lt;b&gt;boom&lt;/b&gt;"),
            "{html}"
        );
        assert!(html.contains("class=\"notice\"") && html.contains("role=\"alert\""));
        e.manager
            .set_update("runner 2.9.0 is the latest".to_string(), false);
        let html = text(send(&e.app, Req::get("/live").cookie(&cookie)).await).await;
        assert!(html.contains("is the latest") && html.contains("class=\"muted\""));
        let resp = send(&e.app, Req::get("/api/v1/status").cookie(&cookie)).await;
        let v: serde_json::Value = serde_json::from_str(&text(resp).await).unwrap();
        assert_eq!(v["runner_update"]["failed"], false);
    }

    #[tokio::test]
    async fn the_dashboard_lists_what_is_left_to_do_on_the_way_to_a_first_runner() {
        let e = env(None).await;
        let cookie = login(&e.app).await;
        let html = dashboard(&e, &cookie).await;
        assert!(html.contains("id=\"getting-started\""), "{html}");
        // The repositories are reachable, none is connected: that is the next step.
        assert!(
            html.contains("<li class=\"current\"><span class=\"mark\" aria-hidden=\"true\">\u{2192}</span><b>Connect a repository</b>"),
            "{html}"
        );
        assert!(html.contains("<li class=\"done\">") && html.contains("Set your password"));
        // Connected, its runner is not online yet: the next step moves on.
        e.manager.connect("o/r").await.unwrap();
        let live = text(send(&e.app, Req::get("/live").cookie(&cookie)).await).await;
        assert!(
            live.contains("<b>A runner waits for jobs</b>") && live.contains("class=\"current\""),
            "{live}"
        );
        assert!(!live.contains("<li class=\"current\"><span class=\"mark\" aria-hidden=\"true\">\u{2192}</span><b>Connect a repository"));
    }

    #[tokio::test]
    async fn status_is_json_with_counts_and_no_secret() {
        let e = env(None).await;
        let cookie = login(&e.app).await;
        dashboard(&e, &cookie).await; // loads the repository list
        e.manager.connect("o/r").await.unwrap();
        let resp = send(&e.app, Req::get("/api/v1/status").cookie(&cookie)).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(
            header(&resp, "content-type")
                .unwrap()
                .starts_with("application/json")
        );
        let v: serde_json::Value = serde_json::from_str(&text(resp).await).unwrap();
        assert_eq!(v["mode"], "jit");
        assert_eq!(v["runners"]["repositories"], 1);
        assert_eq!(v["runners"]["busy"], 0);
        assert!(v["version"].is_string());
    }

    #[tokio::test]
    async fn a_log_panel_of_a_runner_that_ended_says_so_and_stops_asking() {
        let e = env(None).await;
        let cookie = login(&e.app).await;
        let mut req = Req::get("/slots/gone/logs").cookie(&cookie);
        req = req.header("hx-request", "true");
        let resp = send(&e.app, req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let html = text(resp).await;
        assert!(
            html.contains("has ended") && !html.contains("hx-get"),
            "{html}"
        );
        assert!(html.contains("data-gone"), "{html}");
    }

    #[test]
    fn the_output_names_its_repository_escapes_its_lines_and_marks_errors() {
        let lines = [
            "<i>line</i>".to_string(),
            "##[error]boom".to_string(),
            "0 errors".to_string(),
        ];
        let panel = pages::logs_fragment("ab12", Some("o/r"), None, &lines).into_string();
        assert!(panel.contains("Output of ab12") && panel.contains("o/r"));
        assert!(panel.contains("&lt;i&gt;line"));
        assert!(
            panel.contains("<span class=\"line error\">##[error]boom"),
            "{panel}"
        );
        assert!(panel.contains("<span class=\"line\">0 errors"), "{panel}");
        assert!(panel.contains("ruche:output"), "{panel}");
    }

    #[tokio::test]
    async fn restart_and_logs_of_an_unknown_runner_are_404_and_restart_needs_the_token() {
        let e = env(None).await;
        let cookie = login(&e.app).await;
        let csrf = csrf_in(&dashboard(&e, &cookie).await);
        let resp = send(&e.app, Req::get("/slots/nope/logs").cookie(&cookie)).await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        let resp = send(
            &e.app,
            Req::post("/slots/nope/restart", &format!("csrf={csrf}")).cookie(&cookie),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        let resp = send(
            &e.app,
            Req::post("/slots/nope/restart", "csrf=wrong").cookie(&cookie),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        let resp = send(&e.app, Req::post("/slots/nope/restart", "csrf=x")).await;
        assert!(resp.status().is_redirection(), "no session: the login page");
    }

    #[tokio::test]
    async fn the_event_stream_announces_a_change_then_a_heartbeat() {
        use futures_util::StreamExt;
        let e = env(None).await;
        let cookie = login(&e.app).await;
        dashboard(&e, &cookie).await; // loads the repository list
        let resp = send(&e.app, Req::get("/events").cookie(&cookie)).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(
            header(&resp, "content-type")
                .unwrap()
                .starts_with("text/event-stream")
        );
        let mut body = resp.into_body().into_data_stream();
        e.manager.connect("o/r").await.unwrap();
        let first = tokio::time::timeout(Duration::from_secs(5), body.next())
            .await
            .expect("an event")
            .unwrap()
            .unwrap();
        let first = String::from_utf8_lossy(&first).to_string();
        assert!(first.contains("event: changed"), "{first}");
        let next = tokio::time::timeout(Duration::from_secs(5), body.next())
            .await
            .expect("a heartbeat")
            .unwrap()
            .unwrap();
        assert!(String::from_utf8_lossy(&next).contains("keepalive"));
    }

    #[tokio::test]
    async fn the_number_of_live_streams_is_limited_and_a_slot_is_freed_when_one_ends() {
        let e = env(None).await;
        let cookie = login(&e.app).await;
        let a = send(&e.app, Req::get("/events").cookie(&cookie)).await;
        let b = send(&e.app, Req::get("/events").cookie(&cookie)).await;
        assert_eq!((a.status(), b.status()), (StatusCode::OK, StatusCode::OK));
        let c = send(&e.app, Req::get("/events").cookie(&cookie)).await;
        assert_eq!(c.status(), StatusCode::SERVICE_UNAVAILABLE);
        drop(a);
        let d = send(&e.app, Req::get("/events").cookie(&cookie)).await;
        assert_eq!(
            d.status(),
            StatusCode::OK,
            "the freed slot can be used again"
        );
        drop((b, d));
    }

    #[tokio::test]
    async fn the_event_stream_ends_with_the_session() {
        use futures_util::StreamExt;
        let e = env(None).await;
        let cookie = login(&e.app).await;
        let csrf = csrf_in(&dashboard(&e, &cookie).await);
        let resp = send(&e.app, Req::get("/events").cookie(&cookie)).await;
        let mut body = resp.into_body().into_data_stream();
        send(
            &e.app,
            Req::post("/logout", &format!("csrf={csrf}")).cookie(&cookie),
        )
        .await;
        // The next wake (the heartbeat period) notices and closes the stream.
        let end = tokio::time::timeout(Duration::from_secs(5), body.next()).await;
        assert!(matches!(end, Ok(None)), "the stream ended: {end:?}");
    }

    #[tokio::test]
    async fn a_live_stream_does_not_keep_the_server_from_stopping() {
        use std::io::{Read, Write};
        let e = env(None).await;
        let state = AppState::new(settings(), None, Some(e.manager.clone()));
        let listener = bind(SocketAddr::from(([127, 0, 0, 1], 0))).await.unwrap();
        let local = listener.local_addr().unwrap();
        // Sign in over the wire: this state has no session yet.
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(serve(listener, state, async {
            let _ = rx.await;
        }));
        let client = tokio::task::spawn_blocking(move || {
            let origin = format!("http://{local}");
            let body = "password=correct+horse";
            let mut s = std::net::TcpStream::connect(local).unwrap();
            write!(
                s,
                "POST /login HTTP/1.1\r\nHost: {local}\r\nOrigin: {origin}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).unwrap();
            let cookie = out
                .lines()
                .find(|l| l.to_lowercase().starts_with("set-cookie:"))
                .unwrap()
                .split(':')
                .nth(1)
                .unwrap()
                .split(';')
                .next()
                .unwrap()
                .trim()
                .to_string();
            let mut stream = std::net::TcpStream::connect(local).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            write!(
                stream,
                "GET /events HTTP/1.1\r\nHost: {local}\r\nCookie: {cookie}\r\n\r\n"
            )
            .unwrap();
            // The headers of the stream (read here: the server runs on the test thread).
            let mut buf = [0u8; 256];
            let n = stream.read(&mut buf).unwrap();
            (stream, String::from_utf8_lossy(&buf[..n]).to_string())
        });
        let (_stream, first) = client.await.unwrap();
        assert!(first.starts_with("HTTP/1.1 200"), "{first}");
        tx.send(()).unwrap();
        let stopped = tokio::time::timeout(Duration::from_secs(5), server).await;
        assert!(
            stopped.is_ok(),
            "the server stopped although a stream was open"
        );
    }

    #[tokio::test]
    async fn persistent_mode_shows_the_one_runner_and_refuses_connections() {
        let e = env_in(None, true).await;
        let cookie = login(&e.app).await;
        let html = dashboard(&e, &cookie).await;
        let csrf = csrf_in(&html);
        assert!(html.contains("<h2>Runner</h2>"), "{html}");
        let list = get(&e, &cookie, "/repositories").await;
        assert!(list.contains("not managed in this mode") && !list.contains("/connect\""));
        assert!(!html.contains("/connect\"") && !html.contains("/disconnect\""));
        let refused = send(
            &e.app,
            Req::post("/repos/o/r/connect", &format!("csrf={csrf}")).cookie(&cookie),
        )
        .await;
        assert_eq!(refused.status(), StatusCode::CONFLICT);
        assert!(!e.manager.is_connected("o/r"));
    }

    #[tokio::test]
    async fn the_jobs_page_has_two_panes_and_says_when_the_asked_runner_has_ended() {
        let e = env(None).await;
        let cookie = login(&e.app).await;
        let page = get(&e, &cookie, "/jobs").await;
        assert!(page.contains("aria-current=\"page\">Jobs<"), "{page}");
        assert!(page.contains("class=\"jobspage\"") && page.contains("id=\"logs\""));
        assert!(page.contains("No runner at the moment.") && page.contains("Choose a runner"));
        // No list of finished jobs is kept here: nothing is said about one.
        assert!(!page.contains("Finished</h2>"), "{page}");
        let gone = get(&e, &cookie, "/jobs?runner=%3Cb%3Ex").await;
        assert!(gone.contains("jobspage open") && gone.contains("has ended"));
        assert!(!gone.contains("<b>x"), "{gone}");
        let anonymous = send(&e.app, Req::get("/jobs")).await;
        assert_eq!(header(&anonymous, "location"), Some("/login"));
        let anonymous = send(&e.app, Req::get("/repositories")).await;
        assert_eq!(header(&anonymous, "location"), Some("/login"));
    }

    #[test]
    fn finished_jobs_show_their_result_and_escape_what_the_runner_printed() {
        let job = |name: &str, result: Option<&str>| RecentJob {
            slot: "a1".to_string(),
            repo: "o/r".to_string(),
            job: name.to_string(),
            result: result.map(str::to_string),
            took: Duration::from_secs(90),
            ago: Duration::from_secs(5),
        };
        let recent = [
            job("<i>lint</i>", Some("Failed")),
            job("build", Some("Succeeded")),
            job("docs", None),
        ];
        let live = pages::Live {
            csrf: "c",
            mode: Mode::Jit,
            web_url: Some("https://github.example/"),
            recent: Some(&recent),
            max_jobs: Some(4),
            idle_runners: 1,
            memory_hold: None,
            repos: None,
            runners: Some(&[RepoView {
                name: "o/r".to_string(),
                slots: vec![],
                error: None,
                retry_in: None,
                queued: 0,
                queue_error: None,
            }]),
            persistent: None,
            watch: None,
            update: None,
            github: None,
            suggested_name: "n",
            getting_started: &[],
            runtime_problem: None,
            newer: None,
        };
        for html in [
            pages::overview(&live).into_string(),
            pages::jobs(&live).into_string(),
        ] {
            assert!(html.contains("&lt;i&gt;lint") && !html.contains("<i>lint"));
            assert!(html.contains("badge failed") && html.contains("badge ok"));
            assert!(html.contains("no result") && html.contains("took 1 min"));
        }
        let home = pages::overview(&live).into_string();
        assert!(
            home.contains("href=\"https://github.example/o/r/actions\""),
            "{home}"
        );
        assert!(home.contains("Last job") && home.contains("<dd>0 of 4</dd>"));
    }

    #[tokio::test]
    async fn connect_and_disconnect_from_the_dashboard() {
        let e = env(None).await;
        let cookie = login(&e.app).await;
        let html = get(&e, &cookie, "/repositories").await;
        let csrf = csrf_in(&html);
        assert!(
            html.contains("/repos/o/r/connect"),
            "a connectable repository has a Connect button"
        );
        assert!(!html.contains("/repos/o/old/connect") && !html.contains("/repos/o/other/connect"));
        assert!(html.contains("needs admin rights") && html.contains("archived"));

        let ok = send(
            &e.app,
            Req::post("/repos/o/r/connect", &format!("csrf={csrf}")).cookie(&cookie),
        )
        .await;
        assert_eq!(ok.status(), StatusCode::SEE_OTHER);
        assert!(e.manager.is_connected("o/r"));
        let html = dashboard(&e, &cookie).await;
        assert!(html.contains("Connected, no runner yet."));
        assert!(html.contains("/repos/o/r/disconnect"));
        let list = get(&e, &cookie, "/repositories").await;
        assert!(!list.contains("/repos/o/r/connect\""), "{list}");

        let gone = send(
            &e.app,
            Req::post("/repos/o/r/disconnect", &format!("csrf={csrf}")).cookie(&cookie),
        )
        .await;
        assert_eq!(gone.status(), StatusCode::SEE_OTHER);
        assert!(!e.manager.is_connected("o/r"));
        let list = get(&e, &cookie, "/repositories").await;
        assert!(list.contains("/repos/o/r/connect"));
    }

    #[tokio::test]
    async fn changing_routes_need_a_session_and_the_csrf_token() {
        let e = env(None).await;
        let anonymous = send(&e.app, Req::post("/repos/o/r/connect", "csrf=x")).await;
        assert_eq!(anonymous.status(), StatusCode::SEE_OTHER);
        assert_eq!(header(&anonymous, "location"), Some("/login"));
        let cookie = login(&e.app).await;
        let csrf = csrf_in(&dashboard(&e, &cookie).await);
        for path in ["/repos/o/r/connect", "/repos/o/r/disconnect"] {
            let wrong = send(&e.app, Req::post(path, "csrf=wrong").cookie(&cookie)).await;
            assert_eq!(wrong.status(), StatusCode::FORBIDDEN, "{path}");
            let no_origin = send(
                &e.app,
                Req::post(path, &format!("csrf={csrf}"))
                    .cookie(&cookie)
                    .origin(None),
            )
            .await;
            assert_eq!(no_origin.status(), StatusCode::FORBIDDEN, "{path}");
        }
        assert!(!e.manager.is_connected("o/r"));
        let get = send(&e.app, Req::get("/repos/o/r/connect").cookie(&cookie)).await;
        assert_eq!(
            get.status(),
            StatusCode::METHOD_NOT_ALLOWED,
            "a GET never changes anything"
        );
        assert!(!e.manager.is_connected("o/r"));
    }

    #[tokio::test]
    async fn a_repository_that_cannot_be_connected_gets_a_clear_answer() {
        let e = env(None).await;
        let cookie = login(&e.app).await;
        let csrf = csrf_in(&dashboard(&e, &cookie).await);
        let post = |path: &'static str| {
            let body = format!("csrf={csrf}");
            let cookie = cookie.clone();
            let app = e.app.clone();
            async move { send(&app, Req::post(path, &body).cookie(&cookie)).await }
        };
        let archived = post("/repos/o/old/connect").await;
        assert_eq!(archived.status(), StatusCode::CONFLICT);
        assert!(text(archived).await.contains("archived"));
        let other = post("/repos/o/other/connect").await;
        assert_eq!(other.status(), StatusCode::CONFLICT);
        assert!(text(other).await.contains("administrator"));
        let unknown = post("/repos/o/nope/connect").await;
        assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn without_a_runner_manager_the_routes_say_so() {
        let t = TempDir::new();
        let _ = t;
        let app = app_with(settings());
        let cookie = login(&app).await;
        let csrf = csrf_in(&text(send(&app, Req::get("/").cookie(&cookie)).await).await);
        let resp = send(
            &app,
            Req::post("/repos/o/r/connect", &format!("csrf={csrf}")).cookie(&cookie),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn the_dashboard_reloads_itself_when_a_period_is_configured() {
        let e = env(Some(Duration::from_secs(7))).await;
        let cookie = login(&e.app).await;
        assert!(
            dashboard(&e, &cookie)
                .await
                .contains(r#"<meta http-equiv="refresh" content="7">"#)
        );
        let e = env(None).await;
        let cookie = login(&e.app).await;
        assert!(!dashboard(&e, &cookie).await.contains("http-equiv"));
    }
}

mod reload_routes {
    use super::*;
    use crate::config::{Config, vars};
    use crate::reload::Reloader;
    use crate::testutil::TempDir;
    use std::collections::HashMap;

    fn write(path: &std::path::Path, text: &str) {
        std::fs::write(path, text).unwrap();
        std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o600))
            .unwrap();
    }

    fn env(t: &TempDir, file: &std::path::Path) -> HashMap<String, String> {
        let mut e = HashMap::new();
        for (k, v) in [
            (vars::DATA_DIR, t.dir("data").to_str().unwrap().to_string()),
            (vars::MODE, "persistent".to_string()),
            (vars::SHUTDOWN_GRACE_SECS, "30".to_string()),
            (vars::RESTART_BACKOFF_MIN_SECS, "2".to_string()),
            (vars::RESTART_BACKOFF_MAX_SECS, "300".to_string()),
            (
                vars::RUNNER_DIR,
                t.dir("runner").to_str().unwrap().to_string(),
            ),
            (vars::RUNNER_ENTRYPOINT, "run.sh".to_string()),
            (vars::SANDBOX, "none".to_string()),
            (vars::ENV_FILE, file.to_str().unwrap().to_string()),
        ] {
            e.insert(k.to_string(), v);
        }
        t.file("runner/run.sh", "");
        t.file("runner/.runner", "{}");
        e
    }

    fn app(t: &TempDir, file: &std::path::Path) -> Router {
        let e = env(t, file);
        let reloader = Arc::new(Reloader::new(
            e.clone(),
            None,
            Config::load(&e).unwrap().values,
        ));
        router(AppState::with_reloader(
            settings(),
            None,
            None,
            Some(reloader),
        ))
    }

    #[tokio::test]
    async fn the_configuration_page_shows_names_and_hides_secrets() {
        let t = TempDir::new();
        let file = t.path().join("ruche.env");
        write(
            &file,
            "RUCHE_LOG_LEVEL=info\nRUCHE_GITHUB_TOKEN=tok-hidden-value\n",
        );
        let app = app(&t, &file);
        assert_eq!(
            send(&app, Req::get("/config")).await.status(),
            StatusCode::SEE_OTHER
        );
        let cookie = login(&app).await;
        let html = text(send(&app, Req::get("/config").cookie(&cookie)).await).await;
        assert!(html.contains("RUCHE_LOG_LEVEL=info"));
        assert!(html.contains("RUCHE_GITHUB_TOKEN=set") && !html.contains("tok-hidden-value"));
    }

    #[tokio::test]
    async fn reload_needs_the_csrf_token_and_says_what_it_did_not_apply() {
        let t = TempDir::new();
        let file = t.path().join("ruche.env");
        write(&file, "RUCHE_LOG_LEVEL=info\n");
        let app = app(&t, &file);
        let cookie = login(&app).await;
        let csrf = csrf_in(&text(send(&app, Req::get("/config").cookie(&cookie)).await).await);
        let wrong = send(&app, Req::post("/reload", "csrf=wrong").cookie(&cookie)).await;
        assert_eq!(wrong.status(), StatusCode::FORBIDDEN);

        // Nothing changed: back to the configuration page.
        let same = send(
            &app,
            Req::post("/reload", &format!("csrf={csrf}")).cookie(&cookie),
        )
        .await;
        assert_eq!(same.status(), StatusCode::SEE_OTHER);

        // A change that needs a restart is not applied, and the page says so (name, never value).
        write(&file, "RUCHE_LOG_LEVEL=debug\n");
        let changed = send(
            &app,
            Req::post("/reload", &format!("csrf={csrf}")).cookie(&cookie),
        )
        .await;
        assert_eq!(changed.status(), StatusCode::OK);
        let html = text(changed).await;
        assert!(html.contains("RUCHE_LOG_LEVEL") && html.contains("restart"));
        assert!(
            text(send(&app, Req::get("/config").cookie(&cookie)).await)
                .await
                .contains("RUCHE_LOG_LEVEL=info"),
            "still the configuration in force"
        );

        // An invalid one is refused: 422, the variable is named, the value is not.
        write(&file, "RUCHE_LOG_LEVEL=typo-that-is-not-a-level\n");
        let bad = send(
            &app,
            Req::post("/reload", &format!("csrf={csrf}")).cookie(&cookie),
        )
        .await;
        assert_eq!(bad.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let html = text(bad).await;
        assert!(html.contains("RUCHE_LOG_LEVEL") && !html.contains("typo-that-is-not-a-level"));
    }

    async fn settings_html(app: &Router, cookie: &str) -> String {
        text(send(app, Req::get("/settings").cookie(cookie)).await).await
    }

    fn settings_file(t: &TempDir) -> std::path::PathBuf {
        t.path().join("data").join(crate::prefs::FILE)
    }

    #[tokio::test]
    async fn the_settings_page_lists_the_runner_settings_and_locks_what_the_environment_sets() {
        let t = TempDir::new();
        let file = t.path().join("ruche.env");
        write(&file, "RUCHE_LOG_LEVEL=info\n");
        let app = app(&t, &file);
        let cookie = login(&app).await;
        let html = settings_html(&app, &cookie).await;
        // Editable: an input that is posted. Locked: shown, disabled, not posted, with its variable.
        assert!(html.contains("Longest job (seconds)"));
        assert!(html.contains("name=\"RUCHE_JOB_MAX_SECS\""), "{html}");
        assert!(
            !html.contains("name=\"RUCHE_LOG_LEVEL\"")
                && html.contains("Set by the environment (<code>RUCHE_LOG_LEVEL</code>)"),
            "{html}"
        );
        assert!(html.contains("action=\"/settings/runtime\""));
        assert!(html.contains("<select id=\"rt-RUCHE_RUNNER_AUTO_UPDATE\""));
        // Nothing in the closed list is a path, an address, a secret or the sandbox.
        for var in [
            vars::BIND_ADDR,
            vars::SANDBOX_RW_BINDS,
            vars::RUNNER_DIR,
            vars::GITHUB_API_URL,
            vars::GITHUB_TOKEN,
        ] {
            assert!(!html.contains(&format!("name=\"{var}\"")), "{var}");
        }
    }

    #[tokio::test]
    async fn the_runner_settings_are_saved_checked_and_shown_again() {
        let t = TempDir::new();
        let file = t.path().join("ruche.env");
        write(&file, "RUCHE_LOG_LEVEL=info\n");
        let app = app(&t, &file);
        assert_eq!(
            send(
                &app,
                Req::post("/settings/runtime", "csrf=x&RUCHE_JOB_MAX_SECS=900")
            )
            .await
            .status(),
            StatusCode::SEE_OTHER,
            "no session: the sign-in page"
        );
        let cookie = login(&app).await;
        let csrf = csrf_in(&settings_html(&app, &cookie).await);
        let wrong = send(
            &app,
            Req::post("/settings/runtime", "csrf=wrong&RUCHE_JOB_MAX_SECS=900").cookie(&cookie),
        )
        .await;
        assert_eq!(wrong.status(), StatusCode::FORBIDDEN);
        assert!(!settings_file(&t).exists());

        let ok = send(
            &app,
            Req::post(
                "/settings/runtime",
                &format!("csrf={csrf}&RUCHE_JOB_MAX_SECS=900"),
            )
            .cookie(&cookie),
        )
        .await;
        assert_eq!(ok.status(), StatusCode::OK);
        // (No runner manager in this test: the value is saved and waits for a start. The live case is
        // tested with a manager in `reload::tests`.)
        assert!(text(ok).await.contains("Saved."));
        let saved = crate::prefs::read(&t.path().join("data")).unwrap();
        assert_eq!(
            saved.get(vars::JOB_MAX_SECS).map(String::as_str),
            Some("900")
        );
        let html = settings_html(&app, &cookie).await;
        assert!(
            html.contains("name=\"RUCHE_JOB_MAX_SECS\"") && html.contains("value=\"900\""),
            "{html}"
        );
        assert!(html.contains("saved here"));
        // An empty field forgets the saved value.
        let forget = send(
            &app,
            Req::post(
                "/settings/runtime",
                &format!("csrf={csrf}&RUCHE_JOB_MAX_SECS="),
            )
            .cookie(&cookie),
        )
        .await;
        assert_eq!(forget.status(), StatusCode::OK);
        assert!(
            crate::prefs::read(&t.path().join("data"))
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn an_invalid_value_is_refused_naming_the_variable_and_nothing_is_written() {
        let t = TempDir::new();
        let file = t.path().join("ruche.env");
        write(&file, "RUCHE_LOG_LEVEL=info\n");
        let app = app(&t, &file);
        let cookie = login(&app).await;
        let csrf = csrf_in(&settings_html(&app, &cookie).await);
        let bad = send(
            &app,
            Req::post(
                "/settings/runtime",
                &format!("csrf={csrf}&RUCHE_JOB_MAX_SECS=soon-secret-looking"),
            )
            .cookie(&cookie),
        )
        .await;
        assert_eq!(bad.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let html = text(bad).await;
        assert!(html.contains("Not saved") && html.contains("RUCHE_JOB_MAX_SECS"));
        assert!(!html.contains("soon-secret-looking"));
        assert!(!settings_file(&t).exists());
    }

    #[tokio::test]
    async fn a_forged_post_cannot_change_the_environment_or_anything_outside_the_list() {
        let t = TempDir::new();
        let file = t.path().join("ruche.env");
        write(&file, "RUCHE_LOG_LEVEL=info\n");
        let app = app(&t, &file);
        let cookie = login(&app).await;
        let csrf = csrf_in(&settings_html(&app, &cookie).await);
        // A variable the environment sets: refused, said, nothing written.
        let env_set = send(
            &app,
            Req::post(
                "/settings/runtime",
                &format!("csrf={csrf}&RUCHE_LOG_LEVEL=debug"),
            )
            .cookie(&cookie),
        )
        .await;
        assert_eq!(env_set.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(text(env_set).await.contains("set by the environment"));
        assert!(!settings_file(&t).exists());
        // Variables outside the list are not read at all: nothing is saved, nothing changes.
        let outside = send(
            &app,
            Req::post(
                "/settings/runtime",
                &format!(
                    "csrf={csrf}&RUCHE_BIND_ADDR=0.0.0.0%3A80&RUCHE_SANDBOX_RW_BINDS=%2F&RUCHE_SANDBOX=none&RUCHE_RUNNER_DIR=%2Ftmp"
                ),
            )
            .cookie(&cookie),
        )
        .await;
        assert_eq!(outside.status(), StatusCode::OK);
        assert!(
            crate::prefs::read(&t.path().join("data"))
                .unwrap()
                .is_empty()
        );
        let shown = text(send(&app, Req::get("/config").cookie(&cookie)).await).await;
        assert!(shown.contains("RUCHE_BIND_ADDR=unset"), "{shown}");
        assert!(shown.contains("RUCHE_SANDBOX_RW_BINDS=unset"), "{shown}");
    }

    #[tokio::test]
    async fn a_setting_that_needs_a_restart_is_saved_and_the_page_says_what_is_in_force() {
        let t = TempDir::new();
        let file = t.path().join("ruche.env");
        write(&file, "RUCHE_LOG_LEVEL=info\n");
        let app = app(&t, &file);
        let cookie = login(&app).await;
        let csrf = csrf_in(&settings_html(&app, &cookie).await);
        let resp = send(
            &app,
            Req::post(
                "/settings/runtime",
                &format!("csrf={csrf}&RUCHE_UI_SESSION_TTL_SECS=7200"),
            )
            .cookie(&cookie),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(
            text(resp)
                .await
                .contains("These apply when Ruche restarts: RUCHE_UI_SESSION_TTL_SECS")
        );
        let html = settings_html(&app, &cookie).await;
        assert!(
            html.contains("Saved: <b>7200</b>. In force until the next start: not set"),
            "{html}"
        );
        assert!(html.contains("next start"));
    }

    #[tokio::test]
    async fn without_a_reloader_there_is_no_runner_settings_section() {
        let app = app_with(settings());
        let cookie = login(&app).await;
        let html = text(send(&app, Req::get("/settings").cookie(&cookie)).await).await;
        assert!(!html.contains("Save the settings") && !html.contains("/settings/runtime"));
        let csrf = csrf_in(&html);
        let resp = send(
            &app,
            Req::post("/settings/runtime", &format!("csrf={csrf}")).cookie(&cookie),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[tokio::test]
    async fn without_a_reloader_the_route_says_so() {
        let app = app_with(settings());
        let cookie = login(&app).await;
        let csrf = csrf_in(&text(send(&app, Req::get("/").cookie(&cookie)).await).await);
        let resp = send(
            &app,
            Req::post("/reload", &format!("csrf={csrf}")).cookie(&cookie),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CONFLICT);
    }
}

mod github_routes {
    use super::*;
    use crate::ghauth::{self, Auth};
    use crate::github::{Client, Settings as GithubSettings};
    use crate::secret::Secret;
    use crate::testutil::{MockResponse, MockServer, TempDir};
    use crate::vault::{Key, Shared, Vault};
    use std::time::Duration;

    const PUBLIC: &str = "https://ruche.example.test";

    struct Env {
        _t: TempDir,
        server: MockServer,
        auth: Arc<Auth>,
        client: Arc<Client>,
        app: Router,
    }

    fn json(status: u16, v: serde_json::Value) -> MockResponse {
        MockResponse::json(status, &v.to_string())
    }

    async fn env() -> Env {
        let t = TempDir::new();
        let server = MockServer::start(|r| {
            let line = r.request_line.as_str();
            if line.starts_with("POST /app-manifests/good-code/conversions") {
                json(201, serde_json::json!({
                    "slug": "my-ruche", "client_id": "Iv1.fakeid", "client_secret": "fake-client-secret",
                    "webhook_secret": "fake-webhook", "pem": "fake-pem"
                }))
            } else if line.starts_with("POST /login/oauth/access_token") {
                let body: serde_json::Value = serde_json::from_str(&r.body).unwrap_or_default();
                if body["code"] == "good" {
                    json(200, serde_json::json!({"access_token": "access-secret-0", "expires_in": 3600, "refresh_token": "refresh-secret-0", "refresh_token_expires_in": 100000}))
                } else {
                    json(200, serde_json::json!({"error": "bad_verification_code"}))
                }
            } else if line.starts_with("GET /user ") {
                json(200, serde_json::json!({"login": "octocat"}))
            } else if line.starts_with("GET /user/installations/7/repositories") {
                json(200, serde_json::json!({"repositories": [
                    {"full_name": "octo/app-one", "private": true, "permissions": {"admin": true}}]}))
            } else if line.starts_with("GET /user/installations") {
                json(200, serde_json::json!({"installations": [{"id": 7}]}))
            } else {
                json(404, serde_json::json!({"message": "Not Found"}))
            }
        })
        .await;
        let client = Arc::new(
            Client::new(GithubSettings {
                api_url: server.url(),
                api_version: "2022-11-28".to_string(),
                token: Secret::new(String::new()),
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
                public_url: PUBLIC.to_string(),
                flow_ttl: Duration::from_secs(600),
                timeout: Duration::from_secs(5),
                user_agent: "ruche-test/0".to_string(),
                env_app: None,
            },
            Arc::new(Shared::new(Vault::new(t.path().join("vault.bin"), key))),
            Some(client.clone()),
        )
        .unwrap();
        let repos = Arc::new(RepoCache::new(client.clone(), Duration::from_secs(3600)));
        let state = AppState::with_auth(settings(), Some(repos), None, None, Some(auth.clone()));
        Env {
            _t: t,
            server,
            auth,
            client,
            app: router(state),
        }
    }

    async fn dashboard(e: &Env, cookie: &str) -> String {
        text(send(&e.app, Req::get("/").cookie(cookie)).await).await
    }

    fn state_in(html: &str) -> String {
        let at = html.find("state=").expect("a state") + 6;
        html[at..].split(['"', '&']).next().unwrap().to_string()
    }

    /// Signs in, creates the App through the pages, returns (cookie, csrf).
    async fn with_app(e: &Env) -> (String, String) {
        let cookie = login(&e.app).await;
        let csrf = csrf_in(&dashboard(e, &cookie).await);
        let page = text(
            send(
                &e.app,
                Req::post(
                    "/github/app/new",
                    &format!("csrf={csrf}&name=Ruche+Test&org="),
                )
                .cookie(&cookie),
            )
            .await,
        )
        .await;
        let state = state_in(&page);
        let back = format!("/github/app/callback?code=good-code&state={state}");
        let resp = send(&e.app, Req::get(Box::leak(back.into_boxed_str()))).await;
        assert_eq!(
            resp.status(),
            StatusCode::OK,
            "no cookie needed on the return"
        );
        (cookie, csrf)
    }

    #[tokio::test]
    async fn the_first_steps_follow_the_github_app() {
        let e = env().await;
        let cookie = login(&e.app).await;
        let html = dashboard(&e, &cookie).await;
        assert!(
            html.contains("<b>Create your GitHub App</b>") && html.contains("class=\"current\""),
            "{html}"
        );
        // The App exists, nobody signed in: the next step is the sign-in.
        let (cookie, _) = with_app(&e).await;
        let html = dashboard(&e, &cookie).await;
        assert!(
            html.contains("<li class=\"current\"><span class=\"mark\" aria-hidden=\"true\">\u{2192}</span><b>Sign in with GitHub</b>"),
            "{html}"
        );
        assert!(html.contains("The App my-ruche exists."), "{html}");
    }

    /// Ruche started without its runners (the first install or the sandbox self-test failed).
    fn app_without_runners(problem: &str) -> Router {
        let s = settings();
        let admin = crate::admin::Admin::new(crate::admin::Settings {
            env: s.password.clone(),
            store: None,
            iterations: None,
            min_chars: None,
        })
        .unwrap();
        router(AppState::with_parts(
            s,
            None,
            None,
            None,
            None,
            Parts {
                admin,
                store: None,
                client: None,
                token_from_env: true,
                runtime_problem: Some(problem.to_string()),
                releases: None,
            },
        ))
    }

    #[tokio::test]
    async fn when_the_runners_are_off_the_page_says_why_and_the_status_too() {
        let app = app_without_runners(
            "the sandbox self-test failed: <b>boom</b>\nCould not open /proc/x: Read-only file system",
        );
        let cookie = login(&app).await;
        let html = text(send(&app, Req::get("/").cookie(&cookie)).await).await;
        assert!(html.contains("id=\"runners-off\"") && html.contains("Runners are off"));
        // The reason is shown as plain text, escaped, with its lines.
        assert!(html.contains("&lt;b&gt;boom&lt;/b&gt;") && !html.contains("<b>boom"));
        assert!(html.contains("Read-only file system"));
        assert!(html.contains("restart Ruche"));
        // The list of first steps names it as the next thing to fix.
        assert!(
            html.contains("<b>The runner program</b>") && html.contains("class=\"current\""),
            "{html}"
        );
        // The live fragment carries it too, and the status says it for a monitor.
        let live = text(send(&app, Req::get("/live").cookie(&cookie)).await).await;
        assert!(live.contains("Runners are off"));
        let v: serde_json::Value = serde_json::from_str(
            &text(send(&app, Req::get("/api/v1/status").cookie(&cookie)).await).await,
        )
        .unwrap();
        assert!(
            v["runtime_problem"]
                .as_str()
                .unwrap()
                .contains("self-test failed")
        );
        assert!(v["runners"].is_null());
        // The health check still answers: the page works.
        assert_eq!(
            send(&app, Req::get("/health")).await.status(),
            StatusCode::OK
        );
    }

    #[tokio::test]
    async fn with_runners_there_is_no_runners_off_box_and_no_problem_in_the_status() {
        let app = app_with(settings());
        let cookie = login(&app).await;
        let html = text(send(&app, Req::get("/").cookie(&cookie)).await).await;
        assert!(!html.contains("Runners are off"));
        let v: serde_json::Value = serde_json::from_str(
            &text(send(&app, Req::get("/api/v1/status").cookie(&cookie)).await).await,
        )
        .unwrap();
        assert!(v["runtime_problem"].is_null());
    }

    #[tokio::test]
    async fn a_newer_release_is_announced_on_the_page_and_in_the_status() {
        let server = crate::testutil::MockServer::start(|_: &crate::testutil::Recorded| {
            crate::testutil::MockResponse::json(
                200,
                r#"{"tag_name":"v999.0.0","html_url":"http://example.test/<notes>"}"#,
            )
        })
        .await;
        let watch = crate::newrelease::Watch::new(crate::newrelease::Settings {
            url: format!("{}/latest", server.url()),
            interval: std::time::Duration::from_secs(3600),
            timeout: std::time::Duration::from_secs(5),
            user_agent: "ruche-test".to_string(),
            current: env!("CARGO_PKG_VERSION").to_string(),
        })
        .unwrap();
        watch.check().await.unwrap();
        let s = settings();
        let admin = crate::admin::Admin::new(crate::admin::Settings {
            env: s.password.clone(),
            store: None,
            iterations: None,
            min_chars: None,
        })
        .unwrap();
        let app = router(AppState::with_parts(
            s,
            None,
            None,
            None,
            None,
            Parts {
                admin,
                store: None,
                client: None,
                token_from_env: true,
                runtime_problem: None,
                releases: Some(watch),
            },
        ));
        let cookie = login(&app).await;
        for page in ["/", "/live"] {
            let html = text(send(&app, Req::get(page).cookie(&cookie)).await).await;
            assert!(
                html.contains("Ruche 999.0.0 is available"),
                "{page}: {html}"
            );
            assert!(html.contains("example.test/&lt;notes&gt;"), "{page}");
        }
        let v: serde_json::Value = serde_json::from_str(
            &text(send(&app, Req::get("/api/v1/status").cookie(&cookie)).await).await,
        )
        .unwrap();
        assert_eq!(v["newer_release"]["version"], "999.0.0");
        // Without a check there is neither.
        let app = app_with(settings());
        let cookie = login(&app).await;
        let html = text(send(&app, Req::get("/").cookie(&cookie)).await).await;
        assert!(!html.contains("newer-release"));
    }

    #[test]
    fn what_the_steps_say_is_escaped_and_nothing_is_shown_without_steps() {
        use crate::onboarding::{State, Step};
        let steps = [Step {
            title: "Do it",
            state: State::Current,
            detail: "<script>alert(1)</script>".to_string(),
        }];
        let live = |steps: &[Step]| {
            pages::overview(&pages::Live {
                csrf: "c",
                mode: Mode::Jit,
                web_url: None,
                recent: None,
                max_jobs: None,
                idle_runners: 1,
                memory_hold: None,
                repos: None,
                runners: None,
                persistent: None,
                watch: None,
                update: None,
                github: None,
                suggested_name: "n",
                getting_started: steps,
                runtime_problem: None,
                newer: None,
            })
            .into_string()
        };
        let html = live(&steps);
        assert!(html.contains("&lt;script&gt;") && !html.contains("<script>alert"));
        assert!(live(&[]).find("getting-started").is_none());
    }

    #[tokio::test]
    async fn the_dashboard_offers_to_create_the_app_first() {
        let e = env().await;
        let cookie = login(&e.app).await;
        let html = dashboard(&e, &cookie).await;
        assert!(
            html.contains("Create my GitHub App") && html.contains("name=\"name\""),
            "{html}"
        );
        assert!(!html.contains("Connect GitHub</button>"));
    }

    #[tokio::test]
    async fn the_manifest_page_may_post_to_github_only_and_only_that_page() {
        let e = env().await;
        let cookie = login(&e.app).await;
        let csrf = csrf_in(&dashboard(&e, &cookie).await);
        let resp = send(
            &e.app,
            Req::post(
                "/github/app/new",
                &format!("csrf={csrf}&name=Ruche+Test&org=my-org"),
            )
            .cookie(&cookie),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let csp = header(&resp, "content-security-policy")
            .unwrap()
            .to_string();
        assert!(
            csp.contains(&format!("form-action 'self' {}", e.server.url())),
            "{csp}"
        );
        assert!(
            csp.contains("default-src 'self'"),
            "the rest of the policy is kept: {csp}"
        );
        let html = text(resp).await;
        assert!(
            html.contains("/organizations/my-org/settings/apps/new?state="),
            "{html}"
        );
        assert!(html.contains("name=\"manifest\""));
        assert!(
            html.contains("&quot;administration&quot;:&quot;write&quot;"),
            "the permissions are shown in the manifest"
        );
        // Every other page keeps the plain policy.
        let other = send(&e.app, Req::get("/health")).await;
        assert!(
            header(&other, "content-security-policy")
                .unwrap()
                .contains("form-action 'self';")
        );
    }

    #[tokio::test]
    async fn creating_the_app_needs_a_session_and_the_token() {
        let e = env().await;
        let resp = send(&e.app, Req::post("/github/app/new", "csrf=x&name=a&org=")).await;
        assert!(resp.status().is_redirection());
        let cookie = login(&e.app).await;
        let resp = send(
            &e.app,
            Req::post("/github/app/new", "csrf=wrong&name=a&org=").cookie(&cookie),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        let resp = send(
            &e.app,
            Req::post("/github/app/new", "csrf=x&name=a&org=")
                .origin(Some("http://evil.test"))
                .cookie(&cookie),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        assert_eq!(e.server.count(), 0);
    }

    /// The redirect that "Connect GitHub" answers with is checked by browsers against the policy of the
    /// dashboard (the page that holds the form): it must allow GitHub's web address as form target.
    #[tokio::test]
    async fn the_dashboard_may_lead_a_form_to_github_and_nothing_else_changes() {
        let e = env().await;
        let (cookie, _) = with_app(&e).await;
        let resp = send(&e.app, Req::get("/").cookie(&cookie)).await;
        let csp = header(&resp, "content-security-policy")
            .unwrap()
            .to_string();
        assert!(
            csp.contains(&format!("form-action 'self' {}", e.server.url())),
            "{csp}"
        );
        assert!(
            csp.contains("default-src 'self'") && csp.contains("frame-ancestors 'none'"),
            "the rest of the policy is kept: {csp}"
        );
        // Other pages keep the plain policy.
        for path in ["/health", "/login", "/settings"] {
            let other = send(&e.app, Req::get(path).cookie(&cookie)).await;
            assert!(
                header(&other, "content-security-policy")
                    .unwrap()
                    .contains("form-action 'self';"),
                "{path}"
            );
        }
    }

    #[tokio::test]
    async fn the_return_from_github_creates_the_app_without_a_session_cookie() {
        let e = env().await;
        let (cookie, _) = with_app(&e).await;
        let html = dashboard(&e, &cookie).await;
        assert!(
            html.contains("my-ruche") && html.contains("Connect GitHub</button>"),
            "{html}"
        );
        assert!(html.contains("/apps/my-ruche/installations/new"));
        assert!(
            !html.contains("fake-client-secret")
                && !html.contains("fake-webhook")
                && !html.contains("fake-pem")
        );
    }

    #[tokio::test]
    async fn a_return_with_an_unknown_state_is_refused_and_asks_nothing_of_github() {
        let e = env().await;
        let resp = send(
            &e.app,
            Req::get("/github/app/callback?code=good-code&state=nope"),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert!(text(resp).await.contains("not one this Ruche started"));
        let resp = send(&e.app, Req::get("/github/callback?code=good&state=nope")).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        let resp = send(&e.app, Req::get("/github/app/callback")).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(e.server.count(), 0);
    }

    #[tokio::test]
    async fn signing_in_redirects_to_github_and_the_return_connects() {
        let e = env().await;
        let (cookie, csrf) = with_app(&e).await;
        // Needs the token.
        let resp = send(
            &e.app,
            Req::post("/github/connect", "csrf=wrong").cookie(&cookie),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        let resp = send(
            &e.app,
            Req::post("/github/connect", &format!("csrf={csrf}")).cookie(&cookie),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        let to = header(&resp, "location").unwrap().to_string();
        assert!(
            to.starts_with(&format!(
                "{}/login/oauth/authorize?client_id=Iv1.fakeid",
                e.server.url()
            )),
            "{to}"
        );
        let back = format!("/github/callback?code=good&state={}", state_in(&to));
        let resp = send(&e.app, Req::get(Box::leak(back.into_boxed_str()))).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(e.client.is_connected());
        let html = dashboard(&e, &cookie).await;
        assert!(
            html.contains("octocat") && html.contains("href=\"/settings#github\""),
            "{html}"
        );
        assert!(
            !html.contains("Disconnect GitHub") && html.contains("id=\"connection\""),
            "once connected, GitHub is one small box: {html}"
        );
        let settings = text(send(&e.app, Req::get("/settings").cookie(&cookie)).await).await;
        assert!(
            settings.contains("id=\"github\"") && settings.contains("Disconnect GitHub"),
            "{settings}"
        );
        assert!(!settings.contains("access-secret-0"));
        let list = text(send(&e.app, Req::get("/repositories").cookie(&cookie)).await).await;
        assert!(
            list.contains("octo/app-one"),
            "the repositories of the installation are listed"
        );
        for secret in ["access-secret-0", "refresh-secret-0", "fake-client-secret"] {
            assert!(!html.contains(secret), "{secret} must never be in a page");
        }
    }

    #[tokio::test]
    async fn a_refusal_on_githubs_page_is_shown_as_a_short_code() {
        let e = env().await;
        let resp = send(&e.app, Req::get("/github/callback?error=access_denied")).await;
        let html = text(resp).await;
        assert!(html.contains("did not connect (access_denied)"));
        let resp = send(
            &e.app,
            Req::get("/github/callback?error=%3Cscript%3Ealert(1)%3C%2Fscript%3E"),
        )
        .await;
        let html = text(resp).await;
        assert!(!html.contains("<script>"), "{html}");
        assert!(!e.client.is_connected());
    }

    #[tokio::test]
    async fn disconnecting_and_forgetting_need_the_token_and_clean_up() {
        let e = env().await;
        let (cookie, csrf) = with_app(&e).await;
        let resp = send(
            &e.app,
            Req::post("/github/connect", &format!("csrf={csrf}")).cookie(&cookie),
        )
        .await;
        let back = format!(
            "/github/callback?code=good&state={}",
            state_in(header(&resp, "location").unwrap())
        );
        send(&e.app, Req::get(Box::leak(back.into_boxed_str()))).await;
        assert!(e.client.is_connected());
        let resp = send(
            &e.app,
            Req::post("/github/disconnect", "csrf=wrong").cookie(&cookie),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        assert!(e.client.is_connected());
        let resp = send(
            &e.app,
            Req::post("/github/disconnect", &format!("csrf={csrf}")).cookie(&cookie),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        assert!(!e.client.is_connected() && !e.auth.view().connected);
        assert!(
            dashboard(&e, &cookie)
                .await
                .contains("Connect GitHub</button>")
        );
        let resp = send(
            &e.app,
            Req::post("/github/app/forget", &format!("csrf={csrf}")).cookie(&cookie),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        assert!(
            dashboard(&e, &cookie)
                .await
                .contains("Create my GitHub App")
        );
    }

    #[tokio::test]
    async fn without_the_ui_connection_the_routes_say_so() {
        let app = app_with(settings());
        let cookie = login(&app).await;
        let csrf = csrf_in(&text(send(&app, Req::get("/").cookie(&cookie)).await).await);
        for uri in [
            "/github/connect",
            "/github/disconnect",
            "/github/app/forget",
        ] {
            let resp = send(
                &app,
                Req::post(uri, &format!("csrf={csrf}")).cookie(&cookie),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::CONFLICT, "{uri}");
        }
        let resp = send(&app, Req::get("/github/callback?code=a&state=b")).await;
        assert_eq!(resp.status(), StatusCode::CONFLICT);
        let html = text(send(&app, Req::get("/").cookie(&cookie)).await).await;
        assert!(
            !html.contains("Create my GitHub App"),
            "no panel in token mode"
        );
    }
}

mod settings_routes {
    use super::*;
    use crate::admin::{self, Admin};
    use crate::ghauth::{self, Auth};
    use crate::github::{Client, Settings as GithubSettings};
    use crate::secret::Secret;
    use crate::testutil::{MockServer, TempDir};
    use crate::vault::{Key, Shared as Store, Vault};
    use std::num::NonZeroU32;
    use std::time::Duration;

    struct Env {
        _t: TempDir,
        store: Arc<Store>,
        admin: Arc<Admin>,
        client: Arc<Client>,
        app: Router,
    }

    fn client() -> Arc<Client> {
        Arc::new(
            Client::new(GithubSettings {
                api_url: "http://127.0.0.1:9".to_string(),
                api_version: "2022-11-28".to_string(),
                token: Secret::new(String::new()),
                timeout: Duration::from_secs(1),
                user_agent: "ruche-test/0".to_string(),
            })
            .unwrap(),
        )
    }

    /// No password anywhere: the first setup is needed. `tweak` changes the web settings.
    async fn env_with(
        tweak: impl FnOnce(&mut Settings),
        with_auth: bool,
    ) -> (Env, Option<MockServer>) {
        let t = TempDir::new();
        let (key, _) = Key::load_or_create(&t.path().join("key")).unwrap();
        let store = Arc::new(Store::new(Vault::new(t.path().join("vault.bin"), key)));
        let admin = Admin::new(admin::Settings {
            env: None,
            store: Some(store.clone()),
            iterations: NonZeroU32::new(1_000),
            min_chars: Some(8),
        })
        .unwrap();
        let mut s = settings();
        s.password = None;
        tweak(&mut s);
        let client = client();
        let (auth, server) = if with_auth {
            let server =
                MockServer::start(|_| crate::testutil::MockResponse::json(404, "{}")).await;
            let a = Auth::open(
                ghauth::Settings {
                    web_url: server.url(),
                    api_url: server.url(),
                    public_url: "https://ruche.example.test".to_string(),
                    flow_ttl: Duration::from_secs(600),
                    timeout: Duration::from_secs(5),
                    user_agent: "ruche-test/0".to_string(),
                    env_app: None,
                },
                store.clone(),
                Some(client.clone()),
            )
            .unwrap();
            (Some(a), Some(server))
        } else {
            (None, None)
        };
        let state = AppState::with_parts(
            s,
            None,
            None,
            None,
            auth,
            Parts {
                admin: admin.clone(),
                store: Some(store.clone()),
                client: Some(client.clone()),
                token_from_env: false,
                runtime_problem: None,
                releases: None,
            },
        );
        (
            Env {
                _t: t,
                store,
                admin,
                client,
                app: router(state),
            },
            server,
        )
    }

    async fn env() -> Env {
        env_with(|_| {}, false).await.0
    }

    const PW: &str = "a long enough password";

    fn form(pairs: &[(&str, &str)]) -> String {
        pairs
            .iter()
            .map(|(k, v)| format!("{k}={}", v.replace(' ', "+")))
            .collect::<Vec<_>>()
            .join("&")
    }

    async fn do_setup(e: &Env) -> String {
        let code = e.admin.setup_code().unwrap();
        let resp = send(
            &e.app,
            Req::post(
                "/setup",
                &form(&[("code", &code), ("password", PW), ("again", PW)]),
            ),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        header(&resp, "set-cookie")
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string()
    }

    async fn csrf_of(e: &Env, cookie: &str) -> String {
        csrf_in(&text(send(&e.app, Req::get("/settings").cookie(cookie)).await).await)
    }

    #[tokio::test]
    async fn until_the_first_setup_nothing_but_the_setup_page_is_served() {
        let e = env().await;
        for uri in [
            "/",
            "/login",
            "/settings",
            "/config",
            "/live",
            "/events",
            "/api/v1/status",
        ] {
            let resp = send(&e.app, Req::get(uri)).await;
            assert_eq!(resp.status(), StatusCode::SEE_OTHER, "{uri}");
            assert_eq!(header(&resp, "location"), Some("/setup"), "{uri}");
        }
        let resp = send(&e.app, Req::post("/login", "password=x")).await;
        assert_eq!(header(&resp, "location"), Some("/setup"));
        assert_eq!(
            send(&e.app, Req::get("/health")).await.status(),
            StatusCode::OK
        );
        assert_eq!(
            send(&e.app, Req::get("/static/app.css")).await.status(),
            StatusCode::OK
        );
        let page = text(send(&e.app, Req::get("/setup")).await).await;
        assert!(page.contains("name=\"code\"") && page.contains("at least 8 characters"));
        let code = e.admin.setup_code().unwrap();
        assert!(!page.contains(&code), "the code is never in a page");
    }

    #[tokio::test]
    async fn a_wrong_code_changes_nothing_and_the_source_is_slowed_down() {
        let e = env().await;
        let wrong = |from: u8| {
            Req::post(
                "/setup",
                &form(&[("code", "WRONG-CODE"), ("password", PW), ("again", PW)]),
            )
            .from(from)
        };
        let first = send(&e.app, wrong(1)).await;
        assert_eq!(first.status(), StatusCode::UNAUTHORIZED);
        assert!(header(&first, "set-cookie").is_none());
        // The same source must wait now, even with the right code.
        assert_eq!(
            send(&e.app, wrong(1)).await.status(),
            StatusCode::TOO_MANY_REQUESTS
        );
        let code = e.admin.setup_code().unwrap();
        let right = Req::post(
            "/setup",
            &form(&[("code", &code), ("password", PW), ("again", PW)]),
        )
        .from(1);
        assert_eq!(
            send(&e.app, right).await.status(),
            StatusCode::TOO_MANY_REQUESTS
        );
        assert!(e.admin.setup_needed());
        // Another source is not affected.
        let other = Req::post(
            "/setup",
            &form(&[("code", &code), ("password", PW), ("again", PW)]),
        )
        .from(2);
        assert_eq!(send(&e.app, other).await.status(), StatusCode::SEE_OTHER);
    }

    #[tokio::test]
    async fn the_setup_needs_matching_passwords_of_the_minimum_length() {
        let e = env().await;
        let code = e.admin.setup_code().unwrap();
        for (p, a, why) in [
            (PW, "another one entirely", "not the same"),
            ("short", "short", "at least 8"),
        ] {
            let resp = send(
                &e.app,
                Req::post(
                    "/setup",
                    &form(&[("code", &code), ("password", p), ("again", a)]),
                ),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
            assert!(text(resp).await.contains(why));
        }
        assert!(
            e.admin.setup_needed(),
            "a valid code with a bad password does not finish it"
        );
    }

    #[tokio::test]
    async fn the_setup_signs_in_and_the_password_then_works_at_the_login() {
        let e = env().await;
        let cookie = do_setup(&e).await;
        let html = text(send(&e.app, Req::get("/").cookie(&cookie)).await).await;
        assert!(html.contains("Sign out"), "signed in after the setup");
        let resp = send(&e.app, Req::get("/setup")).await;
        assert_eq!(
            header(&resp, "location"),
            Some("/login"),
            "the setup is over"
        );
        let ok = send(&e.app, Req::post("/login", &form(&[("password", PW)]))).await;
        assert_eq!(ok.status(), StatusCode::SEE_OTHER);
        let bad = send(
            &e.app,
            Req::post("/login", &form(&[("password", "wrong password")])),
        )
        .await;
        assert_eq!(bad.status(), StatusCode::UNAUTHORIZED);
        // The store holds a hash, not the password.
        let raw = std::fs::read(e._t.path().join("vault.bin")).unwrap();
        assert!(!raw.windows(6).any(|w| w == b"enough"));
    }

    #[tokio::test]
    async fn changing_the_password_needs_the_current_one_and_ends_the_other_sessions() {
        let e = env().await;
        let a = do_setup(&e).await;
        let b = {
            let r = send(&e.app, Req::post("/login", &form(&[("password", PW)]))).await;
            header(&r, "set-cookie")
                .unwrap()
                .split(';')
                .next()
                .unwrap()
                .to_string()
        };
        let csrf = csrf_of(&e, &a).await;
        let wrong = send(
            &e.app,
            Req::post(
                "/settings/password",
                &format!(
                    "csrf={csrf}&{}",
                    form(&[
                        ("current", "nope nope nope"),
                        ("new", "brand new password"),
                        ("again", "brand new password")
                    ])
                ),
            )
            .cookie(&a),
        )
        .await;
        assert_eq!(wrong.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(text(wrong).await.contains("current password is wrong"));
        let ok = send(
            &e.app,
            Req::post(
                "/settings/password",
                &format!(
                    "csrf={csrf}&{}",
                    form(&[
                        ("current", PW),
                        ("new", "brand new password"),
                        ("again", "brand new password")
                    ])
                ),
            )
            .cookie(&a),
        )
        .await;
        assert_eq!(ok.status(), StatusCode::OK);
        assert!(text(ok).await.contains("The password was changed."));
        // The session that changed it stays, the other one ended.
        assert_eq!(
            send(&e.app, Req::get("/settings").cookie(&a))
                .await
                .status(),
            StatusCode::OK
        );
        assert!(
            send(&e.app, Req::get("/settings").cookie(&b))
                .await
                .status()
                .is_redirection()
        );
        let old = send(&e.app, Req::post("/login", &form(&[("password", PW)]))).await;
        assert_eq!(old.status(), StatusCode::UNAUTHORIZED);
        let new = send(
            &e.app,
            Req::post("/login", &form(&[("password", "brand new password")])).from(9),
        )
        .await;
        assert_eq!(new.status(), StatusCode::SEE_OTHER);
    }

    #[tokio::test]
    async fn a_password_from_the_environment_is_shown_as_such_and_cannot_be_changed() {
        let app = app_with(settings());
        let cookie = login(&app).await;
        let html = text(send(&app, Req::get("/settings").cookie(&cookie)).await).await;
        assert!(
            html.contains("Set by the environment (read only)."),
            "{html}"
        );
        assert!(!html.contains("name=\"current\""), "no change form");
        let csrf = csrf_in(&text(send(&app, Req::get("/").cookie(&cookie)).await).await);
        let resp = send(
            &app,
            Req::post(
                "/settings/password",
                &format!("csrf={csrf}&current=x&new=y&again=y"),
            )
            .cookie(&cookie),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(text(resp).await.contains("environment"));
    }

    #[tokio::test]
    async fn a_token_typed_in_the_settings_is_stored_used_and_never_shown() {
        let e = env().await;
        let cookie = do_setup(&e).await;
        let csrf = csrf_of(&e, &cookie).await;
        assert!(!e.client.is_connected());
        let page = text(send(&e.app, Req::get("/settings").cookie(&cookie)).await).await;
        assert!(page.contains("Save the token"));
        let resp = send(
            &e.app,
            Req::post(
                "/settings/github-token",
                &format!("csrf={csrf}&token=ghp_typed-secret-token"),
            )
            .cookie(&cookie),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let html = text(resp).await;
        assert!(html.contains("The GitHub token was saved.") && html.contains("Remove the token"));
        assert!(
            !html.contains("ghp_typed-secret-token"),
            "never shown again"
        );
        assert!(e.client.is_connected());
        let doc = e.store.read().unwrap();
        assert_eq!(doc.github_token.unwrap().expose(), "ghp_typed-secret-token");
        let raw = std::fs::read(e._t.path().join("vault.bin")).unwrap();
        assert!(!raw.windows(10).any(|w| w == b"ghp_typed-"));
        for uri in ["/", "/settings", "/config"] {
            let page = text(send(&e.app, Req::get(uri).cookie(&cookie)).await).await;
            assert!(!page.contains("ghp_typed-secret-token"), "{uri}");
        }
        // Bad values are refused, removal works.
        let bad = send(
            &e.app,
            Req::post(
                "/settings/github-token",
                &format!("csrf={csrf}&token=has+space"),
            )
            .cookie(&cookie),
        )
        .await;
        assert_eq!(bad.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let gone = send(
            &e.app,
            Req::post("/settings/github-token/clear", &format!("csrf={csrf}")).cookie(&cookie),
        )
        .await;
        assert_eq!(gone.status(), StatusCode::OK);
        assert!(!e.client.is_connected() && e.store.read().unwrap().github_token.is_none());
    }

    #[tokio::test]
    async fn every_change_needs_a_session_the_token_and_the_origin() {
        let e = env().await;
        let cookie = do_setup(&e).await;
        let csrf = csrf_of(&e, &cookie).await;
        for (uri, body) in [
            ("/settings/password", "current=a&new=b&again=b"),
            ("/settings/github-token", "token=abc"),
            ("/settings/github-token/clear", ""),
            ("/settings/app", "client_id=a&slug=b&client_secret=c"),
        ] {
            let no_session = send(&e.app, Req::post(uri, &format!("csrf={csrf}&{body}"))).await;
            assert!(no_session.status().is_redirection(), "{uri}");
            let bad_csrf = send(
                &e.app,
                Req::post(uri, &format!("csrf=wrong&{body}")).cookie(&cookie),
            )
            .await;
            assert_eq!(bad_csrf.status(), StatusCode::FORBIDDEN, "{uri}");
            let foreign = send(
                &e.app,
                Req::post(uri, &format!("csrf={csrf}&{body}"))
                    .origin(Some("http://evil.test"))
                    .cookie(&cookie),
            )
            .await;
            assert_eq!(foreign.status(), StatusCode::FORBIDDEN, "{uri}");
        }
        assert!(e.store.read().unwrap().github_token.is_none());
    }

    #[tokio::test]
    async fn an_app_made_by_hand_can_be_typed_in_when_there_is_none() {
        let (e, _server) = env_with(|_| {}, true).await;
        let cookie = do_setup(&e).await;
        let csrf = csrf_of(&e, &cookie).await;
        let page = text(send(&e.app, Req::get("/settings").cookie(&cookie)).await).await;
        assert!(page.contains("Save the App"));
        let bad = send(
            &e.app,
            Req::post(
                "/settings/app",
                &format!("csrf={csrf}&client_id=a%2Fb&slug=x&client_secret=s"),
            )
            .cookie(&cookie),
        )
        .await;
        assert_eq!(bad.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let ok = send(
            &e.app,
            Req::post(
                "/settings/app",
                &format!(
                    "csrf={csrf}&client_id=Iv1.fake&slug=my-app&client_secret=typed-client-secret"
                ),
            )
            .cookie(&cookie),
        )
        .await;
        assert_eq!(ok.status(), StatusCode::OK);
        let html = text(ok).await;
        assert!(html.contains("my-app") && !html.contains("typed-client-secret"));
        let doc = e.store.read().unwrap();
        assert_eq!(
            doc.app.unwrap().client_secret.expose(),
            "typed-client-secret"
        );
        // A second one is refused until the first is forgotten.
        let again = send(
            &e.app,
            Req::post(
                "/settings/app",
                &format!("csrf={csrf}&client_id=Iv1.other&slug=other&client_secret=x"),
            )
            .cookie(&cookie),
        )
        .await;
        assert_eq!(again.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[tokio::test]
    async fn with_an_app_the_token_is_not_set_in_the_settings() {
        let (e, _server) = env_with(|_| {}, true).await;
        let cookie = do_setup(&e).await;
        let csrf = csrf_of(&e, &cookie).await;
        for (uri, body, why) in [
            ("/settings/github-token", "token=abc", "not set here"),
            ("/settings/github-token/clear", "", "no stored token"),
        ] {
            let resp = send(
                &e.app,
                Req::post(uri, &format!("csrf={csrf}&{body}")).cookie(&cookie),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY, "{uri}");
            assert!(text(resp).await.contains(why), "{uri}");
        }
        assert!(e.store.read().unwrap().github_token.is_none());
        assert!(!e.client.is_connected());
    }

    #[tokio::test]
    async fn what_needs_an_app_or_runners_says_so_without_them() {
        let e = env().await;
        let cookie = do_setup(&e).await;
        let csrf = csrf_of(&e, &cookie).await;
        let app = send(
            &e.app,
            Req::post(
                "/settings/app",
                &format!("csrf={csrf}&client_id=a&slug=b&client_secret=c"),
            )
            .cookie(&cookie),
        )
        .await;
        assert_eq!(app.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(text(app).await.contains("not connected through an App"));
        let restart = send(
            &e.app,
            Req::post("/slots/x/restart", &format!("csrf={csrf}")).cookie(&cookie),
        )
        .await;
        assert_eq!(restart.status(), StatusCode::CONFLICT);
        let events = send(&e.app, Req::get("/events").cookie(&cookie)).await;
        assert_eq!(events.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn a_return_from_github_with_missing_parts_is_a_bad_request() {
        let (e, server) = env_with(|_| {}, true).await;
        for uri in [
            "/github/app/callback",
            "/github/app/callback?code=x",
            "/github/callback",
            "/github/callback?state=x",
        ] {
            // The first setup comes first: no return is taken before it.
            assert!(
                send(&e.app, Req::get(uri)).await.status().is_redirection(),
                "{uri}"
            );
        }
        do_setup(&e).await;
        for uri in [
            "/github/app/callback",
            "/github/app/callback?code=x",
            "/github/callback",
            "/github/callback?state=x",
        ] {
            let resp = send(&e.app, Req::get(uri)).await;
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{uri}");
            assert!(text(resp).await.contains("did not send what was expected"));
        }
        assert_eq!(server.unwrap().count(), 0, "GitHub was not asked");
    }

    #[tokio::test]
    async fn plain_http_on_a_non_loopback_address_is_warned_about() {
        let (e, _) = env_with(|s| s.bind_loopback = false, false).await;
        let setup = text(send(&e.app, Req::get("/setup")).await).await;
        assert!(setup.contains("not served over HTTPS"));
        let cookie = do_setup(&e).await;
        let page = text(send(&e.app, Req::get("/settings").cookie(&cookie)).await).await;
        assert!(page.contains("not served over HTTPS"));
        let (e, _) = env_with(
            |s| {
                s.bind_loopback = false;
                s.cookie_secure = true;
            },
            false,
        )
        .await;
        assert!(
            !text(send(&e.app, Req::get("/setup")).await)
                .await
                .contains("not served over HTTPS")
        );
        let (e, _) = env_with(|_| {}, false).await; // loopback
        assert!(
            !text(send(&e.app, Req::get("/setup")).await)
                .await
                .contains("not served over HTTPS")
        );
    }
}
