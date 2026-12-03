//! "Prepare CI": reads the workflows of a connected repository and moves the `runs-on` of the
//! chosen jobs to Ruche's labels. Only on request. With the rights to write it opens a draft pull
//! request from a branch of its own; without them it shows the new files to paste on GitHub.

use super::{Shared, authorize, current_session, pages};
use crate::ci::{self, Status};
use crate::github::contents::{BRANCH_PREFIX, RepoInfo, Rights, Workflow, encode_path};
use crate::github::{Client, Error};
use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use maud::{Markup, html};
use std::sync::Arc;

const COMMIT_MESSAGE: &str = "ci: run jobs on self-hosted runners";
const PR_TITLE: &str = "Run CI jobs on self-hosted runners";

/// What both the page and the write need.
struct Context {
    csrf: String,
    repo: String,
    client: Arc<Client>,
    labels: Vec<String>,
    /// GitHub's web address, to link to it (known when GitHub is connected with an App).
    web: Option<String>,
    app_mode: bool,
}

fn refuse(status: StatusCode, title: &str, text: &str) -> Response {
    (status, pages::message(title, text)).into_response()
}

/// The session and the repository, which must be one Ruche runs runners for.
fn context(
    state: &Shared,
    headers: &HeaderMap,
    owner: &str,
    name: &str,
) -> Result<Context, Box<Response>> {
    let Some((_, csrf)) = current_session(state, headers) else {
        return Err(Box::new(Redirect::to("/login").into_response()));
    };
    let repo = format!("{owner}/{name}");
    let (Some(runners), Some(repos)) = (&state.runners, &state.repos) else {
        return Err(Box::new(refuse(
            StatusCode::CONFLICT,
            "Not available",
            "Runners are not managed in this mode.",
        )));
    };
    if !runners.is_connected(&repo) {
        return Err(Box::new(refuse(
            StatusCode::NOT_FOUND,
            "Not connected",
            "Connect the repository first.",
        )));
    }
    Ok(Context {
        csrf,
        repo,
        client: repos.client().clone(),
        labels: runners.labels(),
        web: state.auth.as_ref().map(|a| a.web_url().to_string()),
        app_mode: state.auth.is_some(),
    })
}

impl Context {
    /// What the App was granted on the owner of the repository. `None` when that is not known.
    async fn rights(&self) -> Result<Option<Rights>, Error> {
        if !self.app_mode {
            return Ok(None);
        }
        let owner = self.repo.split('/').next().unwrap_or("");
        self.client.rights(owner).await
    }

    fn link(&self, tail: &str) -> Option<String> {
        self.web
            .as_ref()
            .map(|w| format!("{}/{}/{tail}", w.trim_end_matches('/'), self.repo))
    }
}

fn failed(error: &Error) -> Response {
    refuse(
        StatusCode::BAD_GATEWAY,
        "Cannot read the repository",
        &error.to_string(),
    )
}

/// The analysis: what would change, and how.
pub(super) async fn show(
    State(state): State<Shared>,
    headers: HeaderMap,
    Path((owner, name)): Path<(String, String)>,
) -> Response {
    let cx = match context(&state, &headers, &owner, &name) {
        Ok(cx) => cx,
        Err(resp) => return *resp,
    };
    let info = match cx.client.repo_info(&cx.repo).await {
        Ok(i) => i,
        Err(e) => return failed(&e),
    };
    // Unknown rights are not an error here: reading is tried, writing is not offered.
    let rights = cx.rights().await.unwrap_or(None);
    if info.private && rights.is_some_and(|r| !r.read) {
        return page(&cx, &info, rights, html! {}).into_response();
    }
    let (files, skipped) = match cx.client.workflows(&cx.repo, &info.default_branch).await {
        Ok(f) => f,
        Err(e) => return failed(&e),
    };
    let body = analysis(&cx, &info, rights, &files, &skipped);
    page(&cx, &info, rights, body).into_response()
}

fn page(cx: &Context, info: &RepoInfo, rights: Option<Rights>, body: Markup) -> Markup {
    let write = rights.is_some_and(|r| r.write);
    let unreadable = info.private && rights.is_some_and(|r| !r.read);
    pages::prepare(
        &cx.csrf,
        html! {
            section {
                h2 { "Prepare CI: " (cx.repo) }
                p {
                    "Ruche reads the workflows of the branch " code { (info.default_branch) }
                    ". Only " code { "runs-on" } " can change, to "
                    code { (ci::yaml_list(&cx.labels)) }
                    " (the labels of " code { "RUCHE_RUNNER_LABELS" } "). Nothing is written unless you ask, and nothing is ever merged."
                }
                @if !info.private {
                    p class="notice" role="alert" {
                        "This repository is public. A pull request from anyone can then run code on this server: GitHub advises against self-hosted runners on public repositories."
                    }
                }
                @if unreadable {
                    p class="notice" role="alert" {
                        "The GitHub App cannot read the files of this private repository. In the App's settings on GitHub, under Permissions & events, set the repository permission Contents to Read-only, save, then approve the new permission where the App is installed."
                    }
                } @else if cx.app_mode && !write {
                    p {
                        "Ruche cannot write to this repository: apply the changes yourself below. To let it open a draft pull request, give the App the repository permissions Contents, Pull requests and Workflows, each Read and write (App settings, Permissions & events), then approve them where it is installed. Know that these let whoever holds Ruche's access change your code and workflows."
                    }
                } @else if !cx.app_mode {
                    p { "With a token, Ruche only shows the changes: apply them yourself below." }
                }
            }
            (body)
        },
    )
}

/// The new text of a file when every job that can change does.
fn proposal(
    file: &Workflow,
    jobs: &[ci::Job],
    labels: &[String],
) -> Option<Result<String, String>> {
    let chosen: Vec<String> = jobs
        .iter()
        .filter(|j| j.status == Status::Replace)
        .map(|j| j.id.clone())
        .collect();
    (!chosen.is_empty()).then(|| ci::rewrite(&file.text, &chosen, labels).map_err(str::to_string))
}

fn analysis(
    cx: &Context,
    info: &RepoInfo,
    rights: Option<Rights>,
    files: &[Workflow],
    skipped: &[String],
) -> Markup {
    let write = rights.is_some_and(|r| r.write);
    let list = ci::yaml_list(&cx.labels);
    let mut offered = false;
    let sections: Vec<Markup> = files
        .iter()
        .enumerate()
        .map(|(index, file)| {
            let jobs = match ci::analyze(&file.text, &cx.labels) {
                Ok(jobs) => jobs,
                Err(why) => {
                    return html! {
                        section { h2 { (file.path) } p class="notice" { "Not read: " (why) } }
                    };
                }
            };
            let new = proposal(file, &jobs, &cx.labels);
            let can_write = write && matches!(new, Some(Ok(_)));
            offered |= can_write;
            html! {
                section {
                    h2 { (file.path) }
                    @if jobs.is_empty() { p class="muted" { "No job." } } @else {
                        table {
                            thead { tr { th { "Job" } th { "runs-on today" } th { "Change" } } }
                            tbody {
                                @for job in &jobs {
                                    tr {
                                        td {
                                            @if can_write && job.status == Status::Replace {
                                                label class="check" {
                                                    input type="checkbox" name="job" value={(file.path) ":" (job.id)} checked;
                                                    " " (job.id)
                                                }
                                            } @else {
                                                (job.id)
                                            }
                                        }
                                        td {
                                            @if job.line > 0 {
                                                code { (job.current) } " " span class="muted" { "line " (job.line) }
                                            } @else {
                                                span class="muted" { "none" }
                                            }
                                        }
                                        td {
                                            @match &job.status {
                                                Status::Replace => { code { "runs-on: " (list) } }
                                                Status::Served => { "none, Ruche already takes it" }
                                                Status::Manual(why) => { "by hand: " (why) }
                                            }
                                            @for warning in &job.warnings {
                                                p class="notice" { "Likely to fail: " (warning) }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    @if can_write {
                        input type="hidden" name="sha" value={(file.path) ":" (file.sha)};
                    }
                    @match &new {
                        Some(Ok(text)) => {
                            details open[!write] {
                                summary { "New content of the file" }
                                // The first line break after the tag is dropped by browsers.
                                textarea id={"new-" (index)} class="file" rows="16" readonly spellcheck="false" { "\n" (text) }
                                p {
                                    button type="button" data-copy={"new-" (index)} hidden { "Copy" }
                                    @if let Some(url) = cx.link(&format!("edit/{}/{}", encode_path(&info.default_branch), file.path)) {
                                        " " a href=(url) rel="noreferrer" { "Edit this file on GitHub" }
                                        " (paste, then choose a new branch and a pull request)"
                                    }
                                }
                            }
                        }
                        Some(Err(why)) => { p class="notice" { (why) } }
                        None => {}
                    }
                }
            }
        })
        .collect();
    html! {
        @if files.is_empty() {
            p { "No workflow found in " code { ".github/workflows" } " on this branch (or GitHub does not let Ruche read it)." }
        }
        @if offered {
            form method="post" action={"/repos/" (cx.repo) "/ci/pull-request"} {
                input type="hidden" name="csrf" value=(cx.csrf);
                input type="hidden" name="labels" value=(list);
                @for section in &sections { (section) }
                @if !info.private {
                    label class="check" {
                        input type="checkbox" name="public" value="yes" required;
                        " This repository is public and I accept that outside pull requests may run on this server."
                    }
                }
                p { button type="submit" class="primary" { "Open a draft pull request with the checked jobs" } }
            }
        } @else {
            @for section in &sections { (section) }
        }
        @if !skipped.is_empty() {
            p class="muted" { "Not read (name or size): " (skipped.join(", ")) }
        }
    }
}

/// Creates a branch, commits the changed files to it and opens a draft pull request. Everything is
/// read again and checked before the first write.
pub(super) async fn open_pull_request(
    State(state): State<Shared>,
    headers: HeaderMap,
    Path((owner, name)): Path<(String, String)>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Response {
    let field = |key: &str| {
        fields
            .iter()
            .find(|(k, _)| k == key)
            .map_or("", |(_, v)| v.as_str())
    };
    if let Err(resp) = authorize(&state, &headers, field("csrf")) {
        return *resp;
    }
    let cx = match context(&state, &headers, &owner, &name) {
        Ok(cx) => cx,
        Err(resp) => return *resp,
    };
    let stop = |text: &str| refuse(StatusCode::CONFLICT, "Nothing was written", text);
    match cx.rights().await {
        Ok(Some(r)) if r.write => {}
        Ok(_) => return stop("The GitHub App does not have the rights to write here."),
        Err(e) => return failed(&e),
    }
    if field("labels") != ci::yaml_list(&cx.labels) {
        return stop("The runner labels changed since the page was shown. Open it again.");
    }
    let info = match cx.client.repo_info(&cx.repo).await {
        Ok(i) => i,
        Err(e) => return failed(&e),
    };
    if !info.private && field("public") != "yes" {
        return stop("This repository is public: confirm that on the page first.");
    }
    let files = match cx.client.workflows(&cx.repo, &info.default_branch).await {
        Ok((files, _)) => files,
        Err(e) => return failed(&e),
    };

    // The chosen jobs, by file.
    let mut chosen: Vec<(&str, Vec<String>)> = Vec::new();
    for (key, value) in &fields {
        if key != "job" {
            continue;
        }
        let Some((path, job)) = value.split_once(':') else {
            return stop("A chosen job is not valid.");
        };
        match chosen.iter_mut().find(|(p, _)| *p == path) {
            Some((_, jobs)) => jobs.push(job.to_string()),
            None => chosen.push((path, vec![job.to_string()])),
        }
    }
    if chosen.is_empty() {
        return stop("No job is checked.");
    }
    let mut changes: Vec<(&Workflow, String, Vec<String>)> = Vec::new();
    for (path, jobs) in chosen {
        let seen = format!("{path}:");
        let sha = fields
            .iter()
            .filter(|(k, _)| k == "sha")
            .find_map(|(_, v)| v.strip_prefix(&seen));
        let Some(file) = files
            .iter()
            .find(|f| f.path == path && Some(f.sha.as_str()) == sha)
        else {
            return stop("A workflow changed since the page was shown. Open it again.");
        };
        match ci::rewrite(&file.text, &jobs, &cx.labels) {
            Ok(new) => changes.push((file, new, jobs)),
            Err(why) => return stop(why),
        }
    }

    let mut random = [0u8; 4];
    if getrandom::fill(&mut random).is_err() {
        return stop("No random source for the branch name.");
    }
    let branch = format!("{BRANCH_PREFIX}{:08x}", u32::from_be_bytes(random));
    let default = info.default_branch.as_str();
    if let Err(e) = cx.client.create_branch(&cx.repo, &branch, default).await {
        return stop(&format!("The branch could not be created: {e}"));
    }
    let compare = cx.link(&format!(
        "compare/{}...{}?quick_pull=1",
        encode_path(default),
        encode_path(&branch)
    ));
    let partly = |what: &str, error: &Error| {
        done(
            &cx,
            StatusCode::BAD_GATEWAY,
            html! {
                p class="notice" role="alert" { (what) ": " (error.to_string()) }
                p { "The branch " code { (branch) } " was created; " code { (default) } " was not touched. Delete the branch on GitHub, or open the pull request from it yourself." }
                @if let Some(url) = &compare { p { a href=(url) rel="noreferrer" { "Compare the branch on GitHub" } } }
            },
        )
    };
    let mut body = String::from(
        "Moves the `runs-on` of these jobs to this repository's self-hosted runners. Nothing else changes.\n\n",
    );
    for (file, new, jobs) in &changes {
        if let Err(e) = cx
            .client
            .commit_workflow(&cx.repo, &branch, default, file, new, COMMIT_MESSAGE)
            .await
        {
            return partly("A file could not be committed", &e);
        }
        body.push_str(&format!("- `{}`: {}\n", file.path, jobs.join(", ")));
        for job in ci::analyze(&file.text, &cx.labels).unwrap_or_default() {
            if jobs.contains(&job.id) {
                for warning in job.warnings {
                    body.push_str(&format!("  - `{}` is likely to fail: {warning}\n", job.id));
                }
            }
        }
    }
    body.push_str("\nOpened by Ruche as a draft: review it before merging.\n");
    match cx
        .client
        .open_draft_pr(&cx.repo, &branch, default, PR_TITLE, &body)
        .await
    {
        Ok(url) => {
            // Only a link into the configured GitHub is shown as one.
            let known = cx.web.as_ref().is_some_and(|w| url.starts_with(w.as_str()));
            done(
                &cx,
                StatusCode::OK,
                html! {
                    p class="good" { "Draft pull request opened. Ruche does not merge it." }
                    p { @if known { a href=(url) rel="noreferrer" { (url) } } @else { (url) } }
                },
            )
        }
        Err(e) => partly("The draft pull request could not be opened", &e),
    }
}

fn done(cx: &Context, status: StatusCode, body: Markup) -> Response {
    let markup = pages::prepare(
        &cx.csrf,
        html! { section { h2 { "Prepare CI: " (cx.repo) } (body) } },
    );
    (status, markup).into_response()
}

#[cfg(test)]
mod tests;
