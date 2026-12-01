//! Server-rendered pages. maud escapes every value by default.

use crate::config::Mode;
use maud::{DOCTYPE, Markup, html};

fn layout(title: &str, body: Markup) -> Markup {
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (title) " - Ruche" }
                link rel="stylesheet" href="/static/app.css";
            }
            body { (body) }
        }
    }
}

pub fn login(notice: Option<&str>) -> Markup {
    layout(
        "Sign in",
        html! {
            main class="narrow" {
                h1 { "Ruche" }
                @if let Some(text) = notice {
                    p class="notice" role="alert" { (text) }
                }
                form method="post" action="/login" {
                    label for="password" { "Password" }
                    input id="password" name="password" type="password" autocomplete="current-password" required autofocus;
                    button type="submit" { "Sign in" }
                }
            }
        },
    )
}

pub fn dashboard(csrf: &str, mode: Mode) -> Markup {
    let mode_label = match mode {
        Mode::Persistent => "persistent",
        Mode::Jit => "jit",
    };
    layout(
        "Dashboard",
        html! {
            header {
                h1 { "Ruche" }
                form method="post" action="/logout" {
                    input type="hidden" name="csrf" value=(csrf);
                    button type="submit" { "Sign out" }
                }
            }
            main {
                p { "Version " (env!("CARGO_PKG_VERSION")) ", mode " (mode_label) "." }
                section {
                    h2 { "Repositories" }
                    p class="muted" { "The repository list arrives with the next milestone." }
                }
            }
        },
    )
}

pub fn message(title: &str, text: &str) -> Markup {
    layout(
        title,
        html! { main class="narrow" { h1 { (title) } p { (text) } } },
    )
}
