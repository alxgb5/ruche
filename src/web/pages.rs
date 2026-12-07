//! Server-rendered pages. maud escapes every value by default.

use crate::config::Mode;
use crate::ghauth;
use crate::github::Repo;
use crate::onboarding::{State as StepState, Step};
use crate::prefs::Kind;
use crate::reload::{FieldView, Source};
use crate::repos::View;
use crate::runners::{
    PERSISTENT_ID, PersistentView, Phase, RecentJob, RepoView, SlotView, UpdateView, WatchView,
};
use maud::{DOCTYPE, Markup, html};
use std::time::Duration;

/// Settings of the vendored htmx: no `eval`, no script tags in answers, no inline style, no
/// history cache, requests to this site only.
const HTMX_CONFIG: &str = r#"{"allowEval":false,"allowScriptTags":false,"includeIndicatorStyles":false,"historyCacheSize":0,"selfRequestsOnly":true}"#;

/// The themes of the page: the value kept by the browser (empty: the default) and its name. Each
/// non-empty value has its block of variables in `app.css`; `theme.js` applies it.
pub const THEMES: [(&str, &str); 5] = [
    ("", "Dark"),
    ("classic", "Classic"),
    ("modern", "Modern"),
    ("mono", "Mono"),
    ("violet", "Violet"),
];

/// The mark: a hexagon (a honeycomb cell), drawn for Ruche.
fn brand() -> Markup {
    html! {
        svg viewBox="0 0 24 24" width="24" height="24" aria-hidden="true" { path d="M12 2 21 7v10l-9 5-9-5V7z" {} }
        "Ruche"
    }
}

/// The pages of the sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Nav {
    Overview,
    Jobs,
    Repositories,
    Settings,
    Config,
}

const NAV: [(Nav, &str, &str); 5] = [
    (Nav::Overview, "/", "Overview"),
    (Nav::Jobs, "/jobs", "Jobs"),
    (Nav::Repositories, "/repositories", "Repositories"),
    (Nav::Settings, "/settings", "Settings"),
    (Nav::Config, "/config", "Configuration"),
];

/// The frame of the signed-in pages: the sidebar (a top bar on a small screen) and the page.
fn shell(csrf: &str, current: Nav, body: Markup) -> Markup {
    html! {
        div class="shell" {
            header class="side" {
                a class="brand" href="/" { (brand()) }
                nav aria-label="Main" {
                    @for (page, path, name) in NAV {
                        a href=(path) aria-current=[(page == current).then_some("page")] { (name) }
                    }
                }
                div class="sidefoot" {
                    // Shown by `theme.js`: without the script there is nothing to choose.
                    select id="theme" aria-label="Theme" hidden {
                        @for (value, name) in THEMES {
                            option value=(value) { "Theme: " (name) }
                        }
                    }
                    form method="post" action="/logout" {
                        input type="hidden" name="csrf" value=(csrf);
                        button type="submit" { "Sign out" }
                    }
                    span class="version" { "Version " (env!("CARGO_PKG_VERSION")) }
                }
            }
            div class="content" { (body) }
        }
    }
}

fn layout(title: &str, refresh: Option<Duration>, live: bool, body: Markup) -> Markup {
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                @if let Some(r) = refresh {
                    meta http-equiv="refresh" content=(r.as_secs());
                }
                @if live {
                    meta name="htmx-config" content=(HTMX_CONFIG);
                    script src="/static/htmx.min.js" defer {}
                    script src="/static/app.js" defer {}
                }
                // Not deferred: the chosen theme is set before anything is drawn.
                script src="/static/theme.js" {}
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
        false,
        html! {
            main class="narrow" {
                h1 { (brand()) }
                @if let Some(text) = notice {
                    p class="notice" role="alert" { (text) }
                }
                form method="post" action="/login" {
                    label for="password" { "Password" }
                    input id="password" name="password" type="password" autocomplete="current-password" required autofocus;
                    button type="submit" class="primary" { "Sign in" }
                }
            }
        },
    )
}

/// The title of a page, with what goes beside it.
fn pagehead(title: &str, beside: Markup) -> Markup {
    html! { div class="pagehead" { h1 { (title) } (beside) } }
}

/// A part of a page that the server sends again whenever something changes (`GET /live`, asked by
/// the event stream). Searches and filters stay outside it, so they keep their value and focus.
fn live_region(view: &str, part: Markup) -> Markup {
    html! {
        div id="live" hx-get={"/live?view=" (view)} hx-trigger="ruche:changed from:body" hx-swap="innerHTML" {
            (part)
        }
    }
}

/// The home page: what runs, the connected repositories, a summary and the latest jobs.
pub fn dashboard(csrf: &str, refresh: Option<Duration>, part: Markup) -> Markup {
    let search = html! {
        // Shown by `app.js`, which does the filtering.
        input type="search" id="card-search" aria-label="Find a connected repository" placeholder="Find a connected repository\u{2026}" autocomplete="off" hidden;
        a class="button" href="/repositories" { "Add a repository" }
    };
    layout(
        "Overview",
        refresh,
        true,
        shell(
            csrf,
            Nav::Overview,
            html! { main class="wide" { (pagehead("Overview", search)) (live_region("overview", part)) } },
        ),
    )
}

/// The list of repositories to connect.
pub fn repositories_page(csrf: &str, refresh: Option<Duration>, part: Markup) -> Markup {
    layout(
        "Repositories",
        refresh,
        true,
        shell(
            csrf,
            Nav::Repositories,
            html! {
                main class="wide" {
                    (pagehead("Repositories", html! {}))
                    (repo_filters())
                    (live_region("repositories", part))
                }
            },
        ),
    )
}

/// Jobs and runners on the left, the output of the chosen one on the right. On a small screen the
/// output takes the place of the list. `selected`: the output asked for by the address.
pub fn jobs_page(
    csrf: &str,
    refresh: Option<Duration>,
    part: Markup,
    selected: Option<Markup>,
) -> Markup {
    layout(
        "Jobs",
        refresh,
        true,
        shell(
            csrf,
            Nav::Jobs,
            html! {
                main class={"jobspage" @if selected.is_some() { " open" }} {
                    div class="runs" {
                        (pagehead("Jobs", html! {}))
                        div id="job-filters" class="filters" hidden {
                            input type="search" id="job-search" aria-label="Find a job" placeholder="Find a job\u{2026}" autocomplete="off";
                            select id="job-status" aria-label="Status" {
                                option value="" { "Status: all" }
                                @for status in ["busy", "idle", "starting", "stopping", "finished"] {
                                    option value=(status) { (status) }
                                }
                            }
                        }
                        (live_region("jobs", part))
                    }
                    section class="output" aria-label="Runner output" {
                        // Shown by `app.js`: without the script none of them can work.
                        div class="logtools" hidden {
                            button type="button" id="log-back" { "Back to the list" }
                            input type="search" id="log-find" aria-label="Find in the output" placeholder="Find in the output\u{2026}" autocomplete="off";
                            span id="log-count" class="muted" role="status" {}
                            button type="button" id="log-follow" aria-pressed="true" { "Follow" }
                            button type="button" id="log-wrap" aria-pressed="true" { "Wrap" }
                            button type="button" id="log-full" aria-pressed="false" { "Full screen" }
                        }
                        div id="logs" {
                            @match selected {
                                Some(output) => (output),
                                None => p class="muted empty" { "Choose a runner in the list to read its output." },
                            }
                        }
                    }
                }
            },
        ),
    )
}

/// What the live parts are built from.
pub struct Live<'a> {
    pub csrf: &'a str,
    pub mode: Mode,
    pub repos: Option<&'a View>,
    pub runners: Option<&'a [RepoView]>,
    pub persistent: Option<&'a PersistentView>,
    pub watch: Option<&'a WatchView>,
    pub update: Option<&'a UpdateView>,
    pub github: Option<&'a ghauth::View>,
    /// Address of GitHub's web pages, when it is known.
    pub web_url: Option<&'a str>,
    /// Finished jobs, newest first; `None` when none are kept.
    pub recent: Option<&'a [RecentJob]>,
    /// The number of runner slots; `None`: no limit (or no runner is managed here).
    pub max_jobs: Option<u32>,
    /// Runners each repository keeps waiting while slots are free.
    pub idle_runners: u32,
    /// No runner is started for lack of memory: MB available, and the threshold.
    pub memory_hold: Option<(u64, u64)>,
    /// Name suggested for a new GitHub App.
    pub suggested_name: &'a str,
    /// The "Getting started" list (empty: nothing to show).
    pub getting_started: &'a [Step],
    /// Why the runners are off (Ruche started without them), if they are.
    pub runtime_problem: Option<&'a str>,
    /// A release of Ruche newer than this one, when the check is on and found one.
    pub newer: Option<&'a crate::newrelease::Newer>,
}

/// The live part of the home page.
pub fn overview(d: &Live<'_>) -> Markup {
    let Live {
        csrf,
        repos,
        runners,
        persistent,
        watch,
        update,
        github,
        suggested_name,
        getting_started,
        runtime_problem,
        newer,
        web_url,
        ..
    } = *d;
    html! {
        @if let Some(problem) = runtime_problem { (runners_off_section(problem)) }
        @if let Some(n) = newer {
            p id="newer-release" role="status" {
                "Ruche " (n.version) " is available. "
                @if let Some(url) = &n.notes_url {
                    a href=(url) rel="noreferrer" { "Release notes" }
                    ". "
                }
                "Ruche does not update itself."
            }
        }
        (getting_started_section(getting_started))
        @if let Some(g) = github {
            @if g.connected {
                @if let Some(error) = &g.error {
                    p class="notice" role="alert" { (error) }
                }
            } @else {
                (github_section(csrf, g, suggested_name))
            }
        }
        @if let Some(w) = watch.filter(|w| w.paused) {
            p class="notice" role="alert" {
                "Jobs are paused: low free memory"
                @if let (Some(now), Some(low)) = (w.available_mb, w.low_mb) {
                    " (" (now) " MB free, under " (low) " MB)"
                }
                "."
            }
        }
        @if let Some(u) = update.filter(|u| u.failed) {
            p class="notice" role="alert" {
                "Runner program: " (u.text) ", checked " (age(u.age)) " ago."
            }
        }
        div class="columns" {
            div class="primarycol" {
                @if let Some(p) = persistent {
                    (persistent_section(csrf, p, "overview"))
                }
                @if let Some(rs) = runners {
                    (running_section(csrf, rs))
                    (connected_section(d, rs, repos, web_url))
                }
            }
            div class="sidecol" {
                (summary_section(d))
                @if let Some(jobs) = d.recent { (recent_section(jobs)) }
                @if let Some(g) = github.filter(|g| g.connected) { (connection_section(g)) }
            }
        }
    }
}

/// The figures of the runners. Only what Ruche knows.
fn summary_section(d: &Live<'_>) -> Markup {
    let count = |phase: Phase| {
        d.runners
            .unwrap_or(&[])
            .iter()
            .flat_map(|r| &r.slots)
            .filter(|s| s.phase == phase)
            .count()
    };
    let mode = match d.mode {
        Mode::Persistent => "persistent",
        Mode::Jit => "jit",
    };
    let free = d.watch.and_then(|w| w.available_mb);
    let update = d.update.filter(|u| !u.failed);
    html! {
        section id="summary" {
            h2 { "Runners" }
            dl {
                @if let Some(runners) = d.runners {
                    dt { "Jobs running" }
                    dd { (count(Phase::Busy)) @if let Some(max) = d.max_jobs { " of " (max) } }
                    dt { "Runner slots taken" }
                    dd {
                        (taken(runners))
                        @match d.max_jobs { Some(max) => { " of " (max) } None => { " (no limit)" } }
                    }
                    dt { "Waiting for a job" }
                    dd { (count(Phase::Idle)) }
                    dt { "Starting" }
                    dd { (count(Phase::Starting)) }
                    dt { "Connected repositories" }
                    dd { (runners.len()) }
                }
                @if let Some(free) = free {
                    dt { "Free memory" }
                    dd { (free) " MB" }
                }
                @if let Some(u) = update {
                    dt { "Runner program" }
                    dd { (u.text) ", checked " (age(u.age)) " ago" }
                }
                dt { "Mode" }
                dd { (mode) }
            }
        }
    }
}

/// The word of a finished job and the class that colours it.
fn result_badge(result: Option<&str>) -> Markup {
    let (class, word) = match result {
        Some("Succeeded") => ("badge ok", "Succeeded"),
        Some("Failed") => ("badge failed", "Failed"),
        Some(other) => ("badge", other),
        None => ("badge", "no result"),
    };
    html! { span class=(class) { (word) } }
}

/// How many finished jobs the home page shows; the Jobs page shows them all.
const RECENT_ON_HOME: usize = 8;

fn recent_section(jobs: &[RecentJob]) -> Markup {
    html! {
        section id="recent" {
            h2 { "Recent jobs" }
            @if jobs.is_empty() {
                p class="muted" { "No job has ended since Ruche started." }
            } @else {
                ul class="plain" {
                    @for job in jobs.iter().take(RECENT_ON_HOME) {
                        li {
                            (result_badge(job.result.as_deref()))
                            b class="repo" title=(job.repo) { (repo_label(&job.slot, &job.repo)) }
                            (job_name(&job.job))
                            span class="muted" { (ticking(job.ago)) " ago, took " (age(job.took)) }
                        }
                    }
                }
                p class="muted" { "Since Ruche started. " a href="/jobs" { "All jobs" } }
            }
        }
    }
}

/// The GitHub connection, once made: one box, managed in the settings.
fn connection_section(g: &ghauth::View) -> Markup {
    html! {
        section id="connection" {
            h2 { "GitHub" }
            p class="muted" {
                "Connected to GitHub"
                @if let Some(login) = &g.login { " as " b { (login) } }
                " through the App " b { (g.app_slug.as_deref().unwrap_or("")) } "."
            }
            p class="links" {
                a href="/settings#github" { "Manage" }
                @if let Some(url) = &g.install_url { a href=(url) { "Choose the repositories the App can reach" } }
            }
        }
    }
}

/// The persistent runner is recorded under its own identifier, not under a repository.
fn repo_label<'a>(slot: &str, repo: &'a str) -> &'a str {
    if slot == PERSISTENT_ID && repo == PERSISTENT_ID {
        "Persistent runner"
    } else {
        repo
    }
}

/// A job name on one line, cut when long; the whole name shows on hover.
fn job_name(job: &str) -> Markup {
    let job = if job.is_empty() { "a job" } else { job };
    html! { span class="job" title=(job) { (job) } }
}

/// The jobs that run now, first on the page. Nothing to show before a repository is connected.
fn running_section(csrf: &str, runners: &[RepoView]) -> Markup {
    let jobs: Vec<(&str, &SlotView)> = runners
        .iter()
        .flat_map(|r| r.slots.iter().map(move |s| (r.name.as_str(), s)))
        .filter(|(_, s)| s.phase == Phase::Busy)
        .collect();
    html! {
        @if !runners.is_empty() {
            section id="running" class=[(!jobs.is_empty()).then_some("active")] {
                h2 { "Running jobs" @if !jobs.is_empty() { " " span class="badge" { (jobs.len()) } } }
                @if jobs.is_empty() {
                    p class="muted" { "No job is running." }
                } @else {
                    ul class="plain" {
                        @for (repo, slot) in &jobs {
                            li class="slotrow" {
                                span class="slot busy" { "busy" }
                                b class="repo" title=(repo) { (repo) }
                                (job_name(slot.job.as_deref().unwrap_or("")))
                                span class="muted" { "for " (ticking(slot.age)) }
                                (slot_tools(csrf, slot, "overview"))
                            }
                        }
                    }
                }
            }
        }
    }
}

/// One card per connected repository: those that work first, then those in trouble.
fn connected_section(
    d: &Live<'_>,
    runners: &[RepoView],
    repos: Option<&View>,
    web_url: Option<&str>,
) -> Markup {
    let csrf = d.csrf;
    let busy = |r: &RepoView| r.slots.iter().any(|s| s.phase == Phase::Busy);
    let mut sorted: Vec<&RepoView> = runners.iter().collect();
    sorted.sort_by_key(|r| (!busy(r), r.error.is_none(), r.name.to_lowercase()));
    let known = repos.and_then(|v| v.snapshot.as_ref());
    html! {
        section id="connected" class="bare" {
            h2 { "Connected repositories" @if !sorted.is_empty() { " " span class="badge" { (sorted.len()) } } }
            @if sorted.is_empty() {
                p class="muted" { "No repository is connected yet. " a href="/repositories" { "Choose one" } "." }
            } @else {
                div class="cards" {
                    @for view in sorted {
                        @let state = if busy(view) { "card busy" } else if view.error.is_some() { "card failing" } else { "card" };
                        @let repo = known.and_then(|s| s.repos.iter().find(|r| r.full_name == view.name));
                        @let last = d.recent.unwrap_or(&[]).iter().find(|j| j.repo == view.name);
                        article class=(state) data-connected=(view.name) {
                            div class="cardhead" {
                                h3 title=(view.name) { (view.name) }
                                @if let Some(repo) = repo { (repo_badges(repo)) }
                            }
                            p class="state" { (repo_state(view)) }
                            @let blocker = no_runner_reason(d, runners, view);
                            @if let Some(reason) = blocker { p class="why" { (reason) } }
                            @if let Some(error) = view.queue_error.as_ref().filter(|_| view.slots.is_empty()) {
                                p class="why" { "Ruche cannot read the job queue of this repository, so it cannot tell that a job waits: " (error) }
                            }
                            @if let Some(job) = last {
                                p class="last" {
                                    span class="muted" { "Last job" }
                                    (result_badge(job.result.as_deref()))
                                    (job_name(&job.job))
                                    span class="muted" { (ticking(job.ago)) " ago" }
                                }
                            }
                            @for slot in working_first(&view.slots) {
                                div class="slotrow" {
                                    span class={"slot " (slot.phase.as_str())} { (slot.phase.as_str()) }
                                    span class="muted" { (ticking(slot.age)) }
                                    @if let Some(job) = &slot.job { (job_name(job)) }
                                    (slot_tools(csrf, slot, "overview"))
                                }
                            }
                            @if let Some(error) = &view.error {
                                p class="notice" role="alert" {
                                    (error)
                                    @if let Some(wait) = view.retry_in { " (next try in " (age(wait)) ")" }
                                }
                            }
                            div class="cardfoot" {
                                a href={"/repos/" (view.name) "/ci"} { "Prepare CI" }
                                @if let Some(url) = web_url {
                                    a href={(url.trim_end_matches('/')) "/" (view.name) "/actions"} rel="noreferrer" { "Actions on GitHub" }
                                }
                                form method="post" action={"/repos/" (view.name) "/disconnect"} {
                                    input type="hidden" name="csrf" value=(csrf);
                                    button type="submit" class="small danger" { "Disconnect" }
                                }
                            }
                        }
                    }
                }
                p id="card-none" class="muted" hidden { "No connected repository matches the search." }
            }
        }
    }
}

/// Runner slots in use, all repositories together.
fn taken(runners: &[RepoView]) -> usize {
    runners.iter().map(|r| r.slots.len()).sum()
}

/// Why a repository that has no runner, or jobs left waiting, does not get one now.
fn no_runner_reason(d: &Live<'_>, runners: &[RepoView], view: &RepoView) -> Option<String> {
    let supply = view
        .slots
        .iter()
        .filter(|s| matches!(s.phase, Phase::Starting | Phase::Idle))
        .count();
    let waiting = (view.queued as usize).saturating_sub(supply);
    if !view.slots.is_empty() && waiting == 0 {
        return None;
    }
    let jobs = match waiting {
        0 => String::new(),
        1 => "1 job waits. ".to_string(),
        n => format!("{n} jobs wait. "),
    };
    if let Some((available, low)) = d.memory_hold {
        return Some(format!(
            "{jobs}No new runner: {available} MB of memory available, under the {low} MB of the memory guard."
        ));
    }
    let used = taken(runners);
    if let Some(max) = d.max_jobs.filter(|max| used >= *max as usize) {
        let busy = runners
            .iter()
            .flat_map(|r| &r.slots)
            .filter(|s| s.phase == Phase::Busy)
            .count();
        let next = if busy >= used {
            "A runner starts when a job ends."
        } else if waiting == 0 {
            "A queued job of this repository takes the slot of an idle runner."
        } else {
            "An idle runner gives its slot to this repository."
        };
        return Some(format!(
            "{jobs}All runner slots are taken ({used} of {max}, {busy} running a job). {next}"
        ));
    }
    (view.slots.is_empty() && waiting == 0 && d.idle_runners == 0)
        .then(|| "No runner is kept waiting: one starts when a job is queued.".to_string())
}

/// What the runners of a repository do now, in one line.
fn repo_state(view: &RepoView) -> &'static str {
    let has = |phase: Phase| view.slots.iter().any(|s| s.phase == phase);
    if has(Phase::Busy) {
        "Running a job"
    } else if has(Phase::Idle) {
        "Waiting for jobs"
    } else if has(Phase::Starting) {
        "Starting a runner"
    } else if view.error.is_some() {
        "The last runner failed"
    } else if has(Phase::Stopping) {
        "Stopping"
    } else {
        "Connected, no runner yet."
    }
}

/// The list of the Jobs page: the runners that live, those with a job first, then the finished
/// jobs. Without a runner of its own, a finished job has no output left to show.
pub fn jobs(d: &Live<'_>) -> Markup {
    let mut live: Vec<(String, SlotView)> = d
        .runners
        .unwrap_or(&[])
        .iter()
        .flat_map(|r| r.slots.iter().map(move |s| (r.name.clone(), s.clone())))
        .collect();
    if let Some(p) = d.persistent
        && let Some(slot) = persistent_slot(p)
    {
        live.push(("Persistent runner".to_string(), slot));
    }
    live.sort_by_key(|(repo, s)| (s.phase != Phase::Busy, repo.to_lowercase(), s.id.clone()));
    let finished = d.recent.unwrap_or(&[]);
    html! {
        @if live.is_empty() {
            p class="muted" { "No runner at the moment." }
        } @else {
            ul class="runlist" aria-label="Runners" {
                @for (repo, slot) in &live {
                    li data-row data-status=(slot.phase.as_str()) {
                        a class="open" href={"/jobs?runner=" (slot.id)} data-runner=(slot.id) hx-get={"/slots/" (slot.id) "/logs"} hx-target="#logs" hx-swap="innerHTML" {
                            span class={"slot " (slot.phase.as_str())} { (slot.phase.as_str()) }
                            b class="repo" title=(repo) { (repo) }
                            @if let Some(job) = &slot.job { (job_name(job)) }
                            span class="muted" { (ticking(slot.age)) }
                        }
                        (restart_form(d.csrf, slot, "jobs"))
                    }
                }
            }
        }
        @if d.recent.is_some() {
            h2 { "Finished" }
            @if finished.is_empty() {
                p class="muted" { "No job has ended since Ruche started." }
            } @else {
                ul class="runlist" aria-label="Finished jobs" {
                    @for job in finished {
                        li data-row data-status="finished" {
                            div class="done" {
                                (result_badge(job.result.as_deref()))
                                b class="repo" title=(job.repo) { (repo_label(&job.slot, &job.repo)) }
                                (job_name(&job.job))
                                span class="muted" { (ticking(job.ago)) " ago, took " (age(job.took)) }
                            }
                        }
                    }
                }
                p class="muted" { "Kept in memory since Ruche started. The output of an ended runner is not kept." }
            }
        }
        p id="job-none" class="muted" hidden { "Nothing matches the search and the status." }
    }
}

/// The runners of a repository, the ones with a job first.
fn working_first(slots: &[SlotView]) -> Vec<&SlotView> {
    let mut sorted: Vec<&SlotView> = slots.iter().collect();
    sorted.sort_by_key(|s| s.phase != Phase::Busy);
    sorted
}

fn repo_badges(repo: &Repo) -> Markup {
    html! {
        span class="badge" { @if repo.private { "private" } @else { "public" } }
        @if repo.archived { " " span class="badge" { "archived" } }
        @if repo.fork { " " span class="badge" { "fork" } }
    }
}

/// A duration the page script keeps counting (without the script: as it was when sent).
fn ticking(d: Duration) -> Markup {
    html! { span data-age=(d.as_secs()) { (age(d)) } }
}

/// Ruche started without its runners: the reason, as plain text, and what to do.
fn runners_off_section(problem: &str) -> Markup {
    html! {
        section id="runners-off" {
            h2 { "Runners are off" }
            p class="notice" role="alert" {
                "Ruche started, and this page works, but no runner can be started: the program that makes them could not be put in place or could not run in the sandbox. Nothing runs your jobs until this is fixed."
            }
            pre { (problem) }
            p class="muted" {
                "Fix the cause, then restart Ruche (in a container: restart it, or redeploy). The container notes in docs/docker.md list what a container must allow for the sandbox to work."
            }
        }
    }
}

/// The list that walks a new installation through its first steps. Plain text, no script.
fn getting_started_section(steps: &[Step]) -> Markup {
    html! {
        @if !steps.is_empty() {
            section id="getting-started" {
                h2 { "Getting started" }
                ol class="steps" {
                    @for step in steps {
                        @let (class, mark, word) = match step.state {
                            StepState::Done => ("done", "\u{2713}", "done"),
                            StepState::Current => ("current", "\u{2192}", "next"),
                            StepState::Todo => ("todo", "\u{00b7}", "later"),
                        };
                        li class=(class) {
                            span class="mark" aria-hidden="true" { (mark) }
                            b { (step.title) }
                            span class="sr" { " (" (word) ")" }
                            @if !step.detail.is_empty() {
                                " " span class="muted" { (step.detail) }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The GitHub connection made from the UI: create the App, sign in, install it, disconnect.
fn github_section(csrf: &str, g: &ghauth::View, suggested_name: &str) -> Markup {
    html! {
        section {
            h2 { "GitHub" }
            @if let Some(error) = &g.error {
                p class="notice" role="alert" { (error) }
            }
            @if g.app_slug.is_none() {
                p { "Ruche talks to GitHub through a GitHub App of your own. Create it here (GitHub asks you to confirm; nothing is created before you do)." }
                form method="post" action="/github/app/new" {
                    input type="hidden" name="csrf" value=(csrf);
                    label for="app-name" { "App name" }
                    input id="app-name" name="name" type="text" value=(suggested_name) maxlength="34" required;
                    label for="app-org" { "Organization (empty for your personal account)" }
                    input id="app-org" name="org" type="text" maxlength="64" autocomplete="off";
                    label class="check" {
                        input type="checkbox" name="write" value="yes";
                        " Optional: let \"Prepare CI\" open draft pull requests (write access to code and workflows)"
                    }
                    button type="submit" class="primary" { "Create my GitHub App" }
                }
            } @else if !g.connected {
                p {
                    "App " b { (g.app_slug.as_deref().unwrap_or("")) } ". "
                    @if g.app_from_env { "Set by the environment. " }
                    "Not connected."
                }
                form method="post" action="/github/connect" {
                    input type="hidden" name="csrf" value=(csrf);
                    button type="submit" class="primary" { "Connect GitHub" }
                }
            }
            @if g.app_slug.is_some() { (app_tools(csrf, g)) }
        }
    }
}

/// The links to the App on GitHub, and the button that forgets it.
fn app_tools(csrf: &str, g: &ghauth::View) -> Markup {
    html! {
        p class="muted links" {
            @if let Some(url) = &g.install_url { a href=(url) { "Choose the repositories the App can reach" } }
            @if let Some(url) = &g.app_url { a href=(url) { "App settings on GitHub" } }
        }
        @if !g.app_from_env {
            form method="post" action="/github/app/forget" {
                input type="hidden" name="csrf" value=(csrf);
                button type="submit" class="small danger" { "Forget this App" }
            }
        }
    }
}

/// Where the GitHub token of `token` mode comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenState {
    Environment,
    Stored,
    Unset,
    /// Not applicable (an App is used, or nothing can be stored).
    NotUsed,
}

pub struct SettingsView {
    pub password_from_env: bool,
    pub password_changeable: bool,
    pub min_chars: Option<usize>,
    pub token: TokenState,
    pub app: Option<ghauth::View>,
    /// The page is reached over plain HTTP on a non-loopback address.
    pub insecure: bool,
    /// The settings of the runners and limits that can be changed here (empty when nothing can be
    /// reloaded, as in the tests of the pages).
    pub runtime: Vec<FieldView>,
}

fn insecure_notice() -> Markup {
    html! {
        p class="notice" role="alert" {
            "This page is not served over HTTPS and Ruche listens on a non-loopback address: what you type here (passwords, tokens) can be read on the way. Put Ruche behind a TLS proxy and set the secure-cookie option."
        }
    }
}

/// First setup: the code printed on the console, and the new password.
pub fn setup(notice: Option<&str>, min_chars: Option<usize>, insecure: bool) -> Markup {
    layout(
        "First setup",
        None,
        false,
        html! {
            main class="narrow" {
                h1 { (brand()) }
                p { "First setup. Ruche printed a setup code on its console (or in its container log) when it started: enter it with the password you want to use." }
                @if insecure { (insecure_notice()) }
                @if let Some(text) = notice {
                    p class="notice" role="alert" { (text) }
                }
                form method="post" action="/setup" autocomplete="off" {
                    label for="code" { "Setup code" }
                    input id="code" name="code" type="text" autocomplete="off" required autofocus;
                    label for="password" { "New password" @if let Some(n) = min_chars { " (at least " (n) " characters)" } }
                    input id="password" name="password" type="password" autocomplete="new-password" required;
                    label for="again" { "New password again" }
                    input id="again" name="again" type="password" autocomplete="new-password" required;
                    button type="submit" class="primary" { "Save and sign in" }
                }
            }
        },
    )
}

/// The settings screen: credentials and identity only. Secrets are never shown again.
pub fn settings(csrf: &str, v: &SettingsView, result: Option<(&str, bool)>) -> Markup {
    layout(
        "Settings",
        None,
        false,
        shell(
            csrf,
            Nav::Settings,
            html! {
                main {
                    (pagehead("Settings", html! {}))
                    p class="muted" { "Credentials and identity are kept in the encrypted store and never shown again. The settings of the runners are kept in a file of the data directory (they hold no secret). A value set by an environment variable always wins, and is shown here as read only." }
                    @if v.insecure { (insecure_notice()) }
                    @if let Some((text, ok)) = result {
                        p class={@if ok { "good" } @else { "notice" }} role=[(!ok).then_some("alert")] { (text) }
                    }
                    section {
                        h2 { "Administrator password" }
                        @if v.password_from_env {
                            p class="muted" { "Set by the environment (read only)." }
                        } @else if v.password_changeable {
                            p class="muted" { "Set here." }
                            form method="post" action="/settings/password" autocomplete="off" {
                                input type="hidden" name="csrf" value=(csrf);
                                label for="cur" { "Current password" }
                                input id="cur" name="current" type="password" autocomplete="current-password" required;
                                label for="new" { "New password" @if let Some(n) = v.min_chars { " (at least " (n) " characters)" } }
                                input id="new" name="new" type="password" autocomplete="new-password" required;
                                label for="again" { "New password again" }
                                input id="again" name="again" type="password" autocomplete="new-password" required;
                                button type="submit" class="primary" { "Change the password" }
                            }
                        }
                    }
                    @match v.token {
                        TokenState::Environment => section {
                            h2 { "GitHub token" }
                            p class="muted" { "Set by the environment (read only)." }
                        },
                        TokenState::Stored => section {
                            h2 { "GitHub token" }
                            p class="muted" { "Set here." }
                            form method="post" action="/settings/github-token" autocomplete="off" {
                                input type="hidden" name="csrf" value=(csrf);
                                label for="tok" { "Replace it" }
                                input id="tok" name="token" type="password" autocomplete="off" required;
                                button type="submit" class="primary" { "Replace the token" }
                            }
                            form method="post" action="/settings/github-token/clear" {
                                input type="hidden" name="csrf" value=(csrf);
                                button type="submit" class="danger" { "Remove the token" }
                            }
                        },
                        TokenState::Unset => section {
                            h2 { "GitHub token" }
                            p class="muted" { "Not set. A fine-grained token with Administration (read and write) and Actions (read) on the repositories to manage." }
                            form method="post" action="/settings/github-token" autocomplete="off" {
                                input type="hidden" name="csrf" value=(csrf);
                                label for="tok" { "Token" }
                                input id="tok" name="token" type="password" autocomplete="off" required;
                                button type="submit" class="primary" { "Save the token" }
                            }
                        },
                        TokenState::NotUsed => {},
                    }
                    @if !v.runtime.is_empty() { (runtime_settings(csrf, &v.runtime)) }
                    @if let Some(app) = &v.app { (app_settings(csrf, app)) }
                }
            },
        ),
    )
}

/// The GitHub App on the settings screen: its connection once it exists, or entering one by hand.
fn app_settings(csrf: &str, app: &ghauth::View) -> Markup {
    html! {
        section id="github" {
            h2 { "GitHub App" }
            @if app.app_slug.is_some() {
                @if let Some(error) = &app.error {
                    p class="notice" role="alert" { (error) }
                }
                p {
                    "App " b { (app.app_slug.as_deref().unwrap_or("")) } ". "
                    @if app.app_from_env { "Set by the environment (read only). " }
                    @if app.connected {
                        "Connected"
                        @if let Some(login) = &app.login { " as " b { (login) } }
                        "."
                    } @else {
                        "Not connected: connect from the dashboard."
                    }
                }
                @if app.connected {
                    form method="post" action="/github/disconnect" {
                        input type="hidden" name="csrf" value=(csrf);
                        button type="submit" class="danger" { "Disconnect GitHub" }
                    }
                }
                (app_tools(csrf, app))
            } @else if app.app_from_env {
                p class="muted" { "Set by the environment (read only)." }
            } @else {
                p class="muted" { "No App yet. Create one from the dashboard, or enter an App you created by hand (its callback address must be your public address followed by /github/callback)." }
                form method="post" action="/settings/app" autocomplete="off" {
                    input type="hidden" name="csrf" value=(csrf);
                    label for="cid" { "Client id" }
                    input id="cid" name="client_id" type="text" autocomplete="off" required;
                    label for="slug" { "Slug" }
                    input id="slug" name="slug" type="text" autocomplete="off" required;
                    label for="cs" { "Client secret" }
                    input id="cs" name="client_secret" type="password" autocomplete="off" required;
                    button type="submit" class="primary" { "Save the App" }
                }
            }
        }
    }
}

/// The settings of the runners and limits: one form, one box per group. A value set by the
/// environment is shown and cannot be edited; an empty field forgets the saved value.
fn runtime_settings(csrf: &str, fields: &[FieldView]) -> Markup {
    let mut groups: Vec<&str> = Vec::new();
    for f in fields {
        if !groups.contains(&f.field.group) {
            groups.push(f.field.group);
        }
    }
    html! {
        form method="post" action="/settings/runtime" autocomplete="off" {
            input type="hidden" name="csrf" value=(csrf);
            @for group in groups {
                section {
                    h2 { (group) }
                    @for f in fields.iter().filter(|f| f.field.group == group) {
                        (runtime_row(f))
                    }
                }
            }
            section {
                h2 { "Apply" }
                p class="muted" { "Every value is checked as the environment's are: nothing is saved that Ruche would refuse to start with. A change marked \"next start\" is saved now and applied when Ruche restarts; the others apply to the runners started from now on (a job that runs is never interrupted)." }
                button type="submit" class="primary" { "Save the settings" }
            }
        }
    }
}

fn runtime_row(f: &FieldView) -> Markup {
    let id = format!("rt-{}", f.field.var);
    // What was saved last, which may not be in force yet.
    let shown = f.pending.as_deref().unwrap_or(&f.value);
    html! {
        label for=(id) { (f.field.label) }
        @if f.source == Source::Environment {
            input id=(id) type="text" value=(f.value) disabled;
            p class="muted" { "Set by the environment (" code { (f.field.var) } "): change it there. " (f.field.help) }
        } @else {
            @match f.field.kind {
                Kind::Text => { input id=(id) name=(f.field.var) type="text" value=(shown) autocomplete="off"; },
                Kind::Bool => {
                    select id=(id) name=(f.field.var) {
                        option value="" selected[shown.is_empty()] { "not set" }
                        option value="true" selected[shown == "true"] { "on" }
                        option value="false" selected[shown == "false"] { "off" }
                    }
                },
                Kind::Choice(options) => {
                    select id=(id) name=(f.field.var) {
                        option value="" selected[shown.is_empty()] { "not set" }
                        @for o in options {
                            option value=(o) selected[shown == *o] { (o) }
                        }
                    }
                },
            }
            p class="muted" {
                (f.field.help)
                @if !f.live { " " span class="badge" { "next start" } }
                @if f.source == Source::Settings { " " span class="badge" { "saved here" } }
            }
            @if let Some(pending) = &f.pending {
                p class="notice" {
                    "Saved: "
                    @if pending.is_empty() { "not set" } @else { b { (pending) } }
                    ". In force until the next start: "
                    @if f.value.is_empty() { "not set" } @else { b { (f.value) } }
                    "."
                }
            }
        }
    }
}

/// The page that posts the manifest to GitHub (a button the administrator presses).
pub fn github_app_form(form: &ghauth::ManifestForm) -> Markup {
    layout(
        "Create the GitHub App",
        None,
        false,
        html! {
            header class="plainbar" { a class="brand" href="/" { (brand()) } a href="/" { "Back" } }
            main {
                p {
                    "GitHub will show a page to confirm the name and create the App. It gets only these repository permissions: Metadata (read), Actions (read), Administration (read and write), "
                    @if form.write { "Contents, Pull requests and Workflows (read and write)" } @else { "Contents (read)" }
                    ". No webhook."
                }
                form method="post" action=(form.action) {
                    input type="hidden" name="manifest" value=(form.manifest);
                    button type="submit" class="primary" { "Continue to GitHub" }
                }
            }
        },
    )
}

/// What the administrator sees after GitHub sent the browser back: the result, and a link (the
/// next page is reached from this one, so the session cookie is sent again).
pub fn github_return(title: &str, text: &str, ok: bool) -> Markup {
    layout(
        title,
        None,
        false,
        html! {
            main class="narrow" {
                h1 { (title) }
                p class={@if ok { "good" } @else { "notice" }} role=[(!ok).then_some("alert")] { (text) }
                p { a href="/" { "Back to the dashboard" } }
            }
        },
    )
}

/// The link to the output of a slot and the restart button.
fn slot_tools(csrf: &str, slot: &SlotView, back: &str) -> Markup {
    html! {
        a href={"/jobs?runner=" (slot.id)} { "log" }
        (restart_form(csrf, slot, back))
    }
}

/// The restart button; `back` names the page to return to.
fn restart_form(csrf: &str, slot: &SlotView, back: &str) -> Markup {
    let busy = slot.phase == Phase::Busy;
    html! {
        @if slot.phase != Phase::Stopping {
            form method="post" action={"/slots/" (slot.id) "/restart"} {
                input type="hidden" name="csrf" value=(csrf);
                input type="hidden" name="back" value=(back);
                @if busy { input type="hidden" name="force" value="1"; }
                button type="submit" class={@if busy { "small danger" } @else { "small" }} {
                    @if busy { "Stop the job and restart" } @else { "Restart" }
                }
            }
        }
    }
}

fn persistent_slot(p: &PersistentView) -> Option<SlotView> {
    p.phase.map(|phase| SlotView {
        id: PERSISTENT_ID.to_string(),
        phase,
        age: p.age,
        pid: None,
        job: p.job.clone(),
    })
}

/// The one runner of `persistent` mode.
fn persistent_section(csrf: &str, p: &PersistentView, back: &str) -> Markup {
    html! {
        section class=[(p.phase == Some(Phase::Busy)).then_some("active")] {
            h2 { "Runner" }
            @match persistent_slot(p) {
                Some(slot) => div class="slotrow" {
                    span class={"slot " (slot.phase.as_str())} { (slot.phase.as_str()) }
                    @if let Some(job) = &slot.job { (job_name(job)) }
                    span class="muted" { "for " (ticking(slot.age)) }
                    (slot_tools(csrf, &slot, back))
                },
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

/// The search and filters of the list. They work in the browser (`app.js`), which shows them:
/// without the script they stay hidden and the whole list is there.
fn repo_filters() -> Markup {
    html! {
        div id="repo-filters" class="filters" hidden {
            input type="search" id="repo-search" aria-label="Find a repository" placeholder="Find a repository\u{2026}" autocomplete="off";
            select id="repo-visibility" aria-label="Visibility" {
                option value="" { "Visibility: all" }
                option value="public" { "Public" }
                option value="private" { "Private" }
            }
            p id="repo-shown" class="muted" role="status" {}
        }
    }
}

/// The live part of the Repositories page.
pub fn repositories(d: &Live<'_>) -> Markup {
    let connected = d.runners.map_or(0, <[RepoView]>::len);
    html! {
        @if connected > 0 {
            p class="muted" { (connected) " connected, shown on the " a href="/" { "overview" } "." }
        }
        @if let Some(url) = d.github.filter(|g| g.connected).and_then(|g| g.install_url.as_ref()) {
            p { a href=(url) { "Choose the repositories the App can reach" } }
        }
        section id="repos" class="bare" {
            div id="repo-list" {
                @match d.repos {
                    None => p class="muted" { "GitHub access is not configured." },
                    Some(view) => (repo_list(d.csrf, view, d.runners, d.persistent.is_some())),
                }
            }
        }
    }
}

fn repo_list(csrf: &str, view: &View, runners: Option<&[RepoView]>, persistent: bool) -> Markup {
    let is_connected =
        |name: &str| runners.is_some_and(|rs| rs.iter().any(|r| r.name.as_str() == name));
    html! {
        @if let Some(error) = &view.error {
            p class="notice" role="alert" { "The list may be out of date: " (error) }
        }
        @if let Some(snapshot) = &view.snapshot {
            @let manageable = snapshot.repos.iter().filter(|r| r.admin && !r.archived).count();
            @let others: Vec<&Repo> = snapshot.repos.iter().filter(|r| !is_connected(&r.full_name)).collect();
            p {
                (snapshot.repos.len()) " repositories, " (manageable)
                " where runners can be connected. Updated " (age(snapshot.fetched.elapsed())) " ago."
            }
            @if others.is_empty() && !snapshot.repos.is_empty() {
                p class="muted" { "Every repository of the list is connected." }
            } @else {
                div class="repo-scroll" tabindex="0" role="region" aria-label="Repository list" {
                    table {
                        thead { tr { th { "Repository" } th { "Visibility" } th { "Notes" } th { "Runners" } } }
                        tbody {
                            @for repo in others {
                                @let visibility = if repo.private { "private" } else { "public" };
                                tr data-repo=(repo.full_name) data-visibility=(visibility) {
                                    td { (repo.full_name) }
                                    td { span class="badge" { (visibility) } }
                                    td {
                                        @if repo.archived { span class="badge" { "archived" } " " }
                                        @if repo.fork { span class="badge" { "fork" } }
                                    }
                                    td { (runner_cell(csrf, repo, runners.is_some(), persistent)) }
                                }
                            }
                        }
                    }
                }
                p id="repo-none" class="muted" hidden { "No repository matches the search and filters." }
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

/// What can be done with a repository that is not connected.
fn runner_cell(csrf: &str, repo: &Repo, managed: bool, persistent: bool) -> Markup {
    html! {
        @if persistent {
            span class="muted" { "not managed in this mode" }
        } @else if repo.archived {
            span class="muted" { "archived" }
        } @else if !repo.admin {
            span class="muted" { "needs admin rights" }
        } @else if managed {
            form method="post" action={"/repos/" (repo.full_name) "/connect"} {
                input type="hidden" name="csrf" value=(csrf);
                button type="submit" class="small primary" { "Connect" }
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
        false,
        shell(
            csrf,
            Nav::Config,
            html! {
                main {
                    (pagehead("Configuration", html! {}))
                    section {
                        h2 { "Configuration in force" }
                        p class="muted" { "Secrets are never shown. The process environment cannot change while Ruche runs; the env file can be read again." }
                        pre { (text) }
                        form method="post" action="/reload" {
                            input type="hidden" name="csrf" value=(csrf);
                            button type="submit" { "Reload" }
                        }
                    }
                }
            },
        ),
    )
}

/// A page that lists problems (each names a variable, never a value).
pub fn problems(title: &str, intro: &str, lines: &[String]) -> Markup {
    layout(
        title,
        None,
        false,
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
        false,
        html! { main class="narrow" { h1 { (title) } p { (text) } p { a href="/" { "Back to the dashboard" } } } },
    )
}

/// True for a line of output that reports a failure.
fn is_error_line(line: &str) -> bool {
    let line = line.to_ascii_lowercase();
    [
        "##[error]",
        "error:",
        "error[",
        "panicked at",
        "completed with result: failed",
    ]
    .iter()
    .any(|mark| line.contains(mark))
}

/// The title of an output.
fn log_head(id: &str, repo: Option<&str>, slot: Option<&SlotView>) -> Markup {
    html! {
        div class="loghead" {
            @if let Some(slot) = slot {
                span class={"slot " (slot.phase.as_str())} { (slot.phase.as_str()) }
            }
            h2 { "Output of " (id) @if let Some(repo) = repo { " " span class="muted" { (repo) } } }
            @if let Some(job) = slot.and_then(|s| s.job.as_deref()) { (job_name(job)) }
        }
    }
}

/// Last lines of the output of a slot (runner output is untrusted: escaped like any text). It
/// asks for itself again when something changes or a line arrives.
pub fn logs_fragment(
    id: &str,
    repo: Option<&str>,
    slot: Option<&SlotView>,
    lines: &[String],
) -> Markup {
    html! {
        div class="log" data-log=(id) hx-get={"/slots/" (id) "/logs"} hx-trigger="ruche:changed from:body, ruche:output from:body" hx-swap="outerHTML" {
            (log_head(id, repo, slot))
            @if lines.is_empty() {
                p class="muted empty" { "Nothing yet." }
            } @else {
                pre tabindex="0" {
                    @for l in lines {
                        span class={"line" @if is_error_line(l) { " error" }} { (l) } "\n"
                    }
                }
            }
        }
    }
}

/// The panel of a runner that is gone: no refresh trigger, so the browser stops asking.
pub fn logs_gone(id: &str) -> Markup {
    html! {
        div class="log" data-log=(id) data-gone {
            (log_head(id, None, None))
            p class="muted ended" { "This runner has ended." }
        }
    }
}

/// The frame of the "Prepare CI" pages.
pub(super) fn prepare(csrf: &str, body: Markup) -> Markup {
    layout(
        "Prepare CI",
        None,
        false,
        shell(
            csrf,
            Nav::Repositories,
            html! {
                main { p { a href="/" { "Back to the dashboard" } } (body) }
                script src="/static/copy.js" defer {}
            },
        ),
    )
}
