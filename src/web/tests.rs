use super::*;
use axum::body::{Body, to_bytes};
use tower::ServiceExt;

const PASSWORD: &str = "correct horse";
const HOST_VALUE: &str = "ruche.test";

fn settings() -> Settings {
    Settings {
        password: Secret::new(PASSWORD.to_string()),
        cookie_secure: false,
        session_ttl: Duration::from_secs(3600),
        login_max_failures: 3,
        login_lock: Duration::from_secs(60),
        mode: Mode::Jit,
    }
}

fn app_with(settings: Settings) -> Router {
    router(AppState::new(settings))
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
async fn login(app: &Router) -> String {
    let resp = send(
        app,
        Req::post("/login", &format!("password={}", "correct+horse")),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let set = header(&resp, "set-cookie").unwrap().to_string();
    set.split(';').next().unwrap().to_string()
}

fn csrf_in(html: &str) -> String {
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
    assert_eq!(header(&resp, "referrer-policy"), Some("no-referrer"));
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
    assert!(!html.contains("<script"));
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
    let state = AppState::new(settings());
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
