//! Server-rendered pages. maud escapes every value by default.

use crate::config::Mode;
use crate::github::Repo;
use crate::repos::View;
use crate::runners::{PersistentView, RepoView, WatchView};
use maud::{DOCTYPE, Markup, html};
use std::time::Duration;

fn layout(title: &str, refresh: Option<Duration>, body: Markup) -> Markup {
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                @if let Some(r) = refresh {
                    meta http-equiv="refresh" content=(r.as_secs());
                }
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
        None,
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

pub fn dashboard(
    csrf: &str,
    mode: Mode,
    refresh: Option<Duration>,
    repos: Option<&View>,
    runners: Option<&[RepoView]>,
    persistent: Option<&PersistentView>,
    watch: Option<&WatchView>,
) -> Markup {
    let mode_label = match mode {
        Mode::Persistent => "persistent",
        Mode::Jit => "jit",
    };
    layout(
        "Dashboard",
        refresh,
        html! {
            header {
                h1 { "Ruche" }
                a href="/config" { "Configuration" }
                form method="post" action="/logout" {
                    input type="hidden" name="csrf" value=(csrf);
                    button type="submit" { "Sign out" }
                }
            }
            main {
                p class="muted" { "Version " (env!("CARGO_PKG_VERSION")) ", mode " (mode_label) "." }
                @if let Some(w) = watch.filter(|w| w.paused) {
                    p class="notice" role="alert" {
                        "Jobs are paused: low free memory"
                        @if let (Some(now), Some(low)) = (w.available_mb, w.low_mb) {
                            " (" (now) " MB free, under " (low) " MB)"
                        }
                        "."
                    }
                }
                @if let Some(p) = persistent {
                    (persistent_section(p))
                }
                (repo_section(csrf, repos, runners, persistent.is_some()))
            }
        },
    )
}

/// The one runner of `persistent` mode.
fn persistent_section(p: &PersistentView) -> Markup {
    html! {
        section {
            h2 { "Runner" }
            @match p.phase {
                Some(phase) => p { span class={"slot " (phase.as_str())} { (phase.as_str()) } " for " (age(p.age)) "." },
                None => p class="muted" { "Not running." },
            }
            @if let Some(error) = &p.error {
                p class="notice" role="alert" {
                    (error)
                    @if let Some(wait) = p.retry_in { " (next try in " (age(wait)) ")" }
                }
            }
        }
    }
}

fn repo_section(
    csrf: &str,
    view: Option<&View>,
    runners: Option<&[RepoView]>,
    persistent: bool,
) -> Markup {
    html! {
        section {
            h2 { "Repositories" }
            @match view {
                None => p class="muted" { "GitHub access is not configured." },
                Some(view) => (repo_list(csrf, view, runners, persistent)),
            }
        }
    }
}

fn repo_list(csrf: &str, view: &View, runners: Option<&[RepoView]>, persistent: bool) -> Markup {
    html! {
        @if let Some(error) = &view.error {
            p class="notice" role="alert" { "The list may be out of date: " (error) }
        }
        @if let Some(snapshot) = &view.snapshot {
            @let manageable = snapshot.repos.iter().filter(|r| r.admin && !r.archived).count();
            p {
                (snapshot.repos.len()) " repositories, " (manageable)
                " where runners can be connected. Updated " (age(snapshot.fetched.elapsed())) " ago."
            }
            table {
                thead { tr { th { "Repository" } th { "Visibility" } th { "Notes" } th { "Runners" } } }
                tbody {
                    @for repo in &snapshot.repos {
                        @let connected = runners.and_then(|rs| rs.iter().find(|r| r.name == repo.full_name));
                        tr {
                            td { (repo.full_name) }
                            td { @if repo.private { "private" } @else { "public" } }
                            td {
                                @if repo.archived { "archived " }
                                @if repo.fork { "fork" }
                            }
                            td { (runner_cell(csrf, repo, connected, runners.is_some(), persistent)) }
                        }
                    }
                }
            }
        } @else if view.error.is_none() {
            p class="muted" { "No repository yet." }
        }
        form method="post" action="/repos/refresh" {
            input type="hidden" name="csrf" value=(csrf);
            button type="submit" { "Refresh" }
        }
    }
}

fn runner_cell(
    csrf: &str,
    repo: &Repo,
    connected: Option<&RepoView>,
    managed: bool,
    persistent: bool,
) -> Markup {
    html! {
        @if let Some(view) = connected {
            @if view.slots.is_empty() {
                "connected, no runner yet"
            } @else {
                @for slot in &view.slots {
                    span class={"slot " (slot.phase.as_str())} { (slot.phase.as_str()) }
                    " "
                }
            }
            @if let Some(error) = &view.error {
                p class="notice" role="alert" {
                    (error)
                    @if let Some(wait) = view.retry_in { " (next try in " (age(wait)) ")" }
                }
            }
            form method="post" action={"/repos/" (repo.full_name) "/disconnect"} {
                input type="hidden" name="csrf" value=(csrf);
                button type="submit" { "Disconnect" }
            }
        } @else if persistent {
            span class="muted" { "not managed in this mode" }
        } @else if repo.archived {
            span class="muted" { "archived" }
        } @else if !repo.admin {
            span class="muted" { "needs admin rights" }
        } @else if managed {
            form method="post" action={"/repos/" (repo.full_name) "/connect"} {
                input type="hidden" name="csrf" value=(csrf);
                button type="submit" { "Connect" }
            }
        } @else {
            "can be connected"
        }
    }
}

/// "12 s", "3 min", "2 h".
fn age(d: Duration) -> String {
    let secs = d.as_secs();
    match secs {
        0..=59 => format!("{secs} s"),
        60..=3599 => format!("{} min", secs / 60),
        _ => format!("{} h", secs / 3600),
    }
}

/// The effective configuration as text, and the reload button.
pub fn config(csrf: &str, text: &str) -> Markup {
    layout(
        "Configuration",
        None,
        html! {
            header {
                h1 { "Configuration" }
                a href="/" { "Back" }
            }
            main {
                p class="muted" { "Secrets are never shown. The process environment cannot change while Ruche runs; the env file can be read again." }
                pre { (text) }
                form method="post" action="/reload" {
                    input type="hidden" name="csrf" value=(csrf);
                    button type="submit" { "Reload" }
                }
            }
        },
    )
}

/// A page that lists problems (each names a variable, never a value).
pub fn problems(title: &str, intro: &str, lines: &[String]) -> Markup {
    layout(
        title,
        None,
        html! {
            main {
                h1 { (title) }
                p { (intro) }
                ul { @for l in lines { li { (l) } } }
                p { a href="/config" { "Back to the configuration" } }
            }
        },
    )
}

pub fn message(title: &str, text: &str) -> Markup {
    layout(
        title,
        None,
        html! { main class="narrow" { h1 { (title) } p { (text) } } },
    )
}
