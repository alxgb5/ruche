//! Tests against the real GitHub API. Ignored by default: they need a token and the maintainer's
//! approval. Run with
//! `RUCHE_TEST_GITHUB_API_URL=... RUCHE_TEST_GITHUB_TOKEN_READ=... cargo test --test real_github -- --ignored`
//! (the token comes from the secret store and is never written anywhere).

use ruche::github::{Client, Settings};
use ruche::secret::Secret;
use std::time::{Duration, Instant};

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"))
}

fn client() -> Client {
    Client::new(Settings {
        api_url: env("RUCHE_TEST_GITHUB_API_URL"),
        api_version: env("RUCHE_TEST_GITHUB_API_VERSION"),
        token: Secret::new(env("RUCHE_TEST_GITHUB_TOKEN_READ")),
        timeout: Duration::from_secs(30),
        user_agent: "ruche-real-test".to_string(),
    })
    .expect("client")
}

#[test]
#[ignore = "needs a real read-only token"]
fn real_list_then_revalidate() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let c = client();
        let started = Instant::now();
        let first = c.list_repos().await.expect("first list");
        let first_time = started.elapsed();
        assert!(!first.is_empty(), "the token should see at least one repository");
        assert!(first.windows(2).all(|w| w[0].full_name.to_lowercase() <= w[1].full_name.to_lowercase()));

        let started = Instant::now();
        let second = c.list_repos().await.expect("second list");
        let second_time = started.elapsed();
        assert_eq!(first, second, "an unchanged list stays the same");
        let admin = first.iter().filter(|r| r.admin).count();
        let private = first.iter().filter(|r| r.private).count();
        eprintln!(
            "real API: {} repositories ({} private, {} with admin rights), first call {:?}, revalidation {:?}",
            first.len(),
            private,
            admin,
            first_time,
            second_time
        );
        // The error text of a wrong token must not hold the token.
        let wrong = Client::new(Settings {
            api_url: env("RUCHE_TEST_GITHUB_API_URL"),
            api_version: env("RUCHE_TEST_GITHUB_API_VERSION"),
            token: Secret::new("not-a-valid-token".to_string()),
            timeout: Duration::from_secs(30),
            user_agent: "ruche-real-test".to_string(),
        })
        .unwrap();
        let err = wrong.list_repos().await.unwrap_err();
        assert!(!err.to_string().contains("not-a-valid-token"));
        eprintln!("real API, wrong token: {err}");
    });
}
