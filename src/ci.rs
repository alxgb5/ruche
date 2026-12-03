//! Reading a GitHub Actions workflow to move its jobs to Ruche's runners ("Prepare CI").
//!
//! Only the `runs-on` value of a job is ever changed, and only when it is written in a plain form
//! (a label or a list of labels). Everything else is left to the person: expressions, runner
//! groups, jobs that need Docker, Windows or macOS. The new text is parsed again and must be the
//! old document with nothing but those values changed, otherwise nothing is proposed.

use saphyr_parser::{Event, Parser, ScalarStyle, Span};
use std::ops::Range;

/// Deepest nesting read: a workflow is a few levels deep.
const MAX_DEPTH: usize = 64;

/// What can be done with a job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Its `runs-on` can be replaced by Ruche's labels.
    Replace,
    /// Ruche's runners already answer to it.
    Served,
    /// To be looked at by hand, with the reason.
    Manual(&'static str),
}

/// One job of a workflow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub id: String,
    /// The `runs-on` as written (empty when there is none).
    pub current: String,
    /// Line of `runs-on`, from 1 (0 when there is none).
    pub line: usize,
    pub status: Status,
    /// What in its steps is likely to fail on Ruche's runners.
    pub warnings: Vec<&'static str>,
}

/// The document, with where each part is written.
#[derive(Debug)]
struct Node {
    kind: Kind,
    /// Byte range in the text (for a mapping or a block list: from its start to its last item).
    range: Range<usize>,
    anchored: bool,
}

#[derive(Debug)]
enum Kind {
    /// Value, and whether it is a `|` or `>` block.
    Scalar(String, bool),
    /// Items, and whether it is written between brackets.
    List(Vec<Node>, bool),
    Map(Vec<(Node, Node)>),
    Alias,
}

impl Node {
    fn text(&self) -> Option<&str> {
        match &self.kind {
            Kind::Scalar(value, _) => Some(value),
            _ => None,
        }
    }

    fn get(&self, key: &str) -> Option<(&Node, &Node)> {
        match &self.kind {
            Kind::Map(entries) => entries
                .iter()
                .find(|(k, _)| k.text() == Some(key))
                .map(|(k, v)| (k, v)),
            _ => None,
        }
    }
}

struct Reader<'a> {
    text: &'a str,
    /// Byte position of each character, and of the end.
    bytes: Vec<usize>,
    events: std::vec::IntoIter<(Event<'a>, Span)>,
}

const NOT_YAML: &str = "this file is not YAML that Ruche can read";

impl<'a> Reader<'a> {
    fn byte(&self, chars: usize) -> usize {
        self.bytes.get(chars).copied().unwrap_or(self.text.len())
    }

    fn node(&mut self, event: Event<'a>, span: Span, depth: usize) -> Result<Node, &'static str> {
        if depth > MAX_DEPTH {
            return Err("this file is nested too deeply");
        }
        let start = self.byte(span.start.index());
        let end = self.byte(span.end.index());
        Ok(match event {
            Event::Scalar(value, style, anchor, _) => Node {
                kind: Kind::Scalar(
                    value.into_owned(),
                    matches!(style, ScalarStyle::Literal | ScalarStyle::Folded),
                ),
                range: start..end,
                anchored: anchor != 0,
            },
            Event::Alias(_) => Node {
                kind: Kind::Alias,
                range: start..end,
                anchored: false,
            },
            Event::SequenceStart(anchor, _) => {
                let bracket = self.text[start..].starts_with('[');
                let mut items = Vec::new();
                let close = loop {
                    let (event, span) = self.events.next().ok_or(NOT_YAML)?;
                    if matches!(event, Event::SequenceEnd) {
                        break self.byte(span.start.index());
                    }
                    items.push(self.node(event, span, depth + 1)?);
                };
                let end = if bracket && self.text[close..].starts_with(']') {
                    close + 1
                } else {
                    items.last().map_or(end, |n| n.range.end)
                };
                Node {
                    kind: Kind::List(items, bracket),
                    range: start..end,
                    anchored: anchor != 0,
                }
            }
            Event::MappingStart(anchor, _) => {
                let mut entries = Vec::new();
                loop {
                    let (event, span) = self.events.next().ok_or(NOT_YAML)?;
                    if matches!(event, Event::MappingEnd) {
                        break;
                    }
                    let key = self.node(event, span, depth + 1)?;
                    let (event, span) = self.events.next().ok_or(NOT_YAML)?;
                    let value = self.node(event, span, depth + 1)?;
                    entries.push((key, value));
                }
                let end = entries.last().map_or(end, |(_, v)| v.range.end);
                Node {
                    kind: Kind::Map(entries),
                    range: start..end,
                    anchored: anchor != 0,
                }
            }
            _ => return Err(NOT_YAML),
        })
    }
}

/// The one document of `text`.
fn parse(text: &str) -> Result<Node, &'static str> {
    let mut events = Vec::new();
    for item in Parser::new_from_str(text) {
        events.push(item.map_err(|_| NOT_YAML)?);
    }
    let documents = events
        .iter()
        .filter(|(e, _)| matches!(e, Event::DocumentStart(_)))
        .count();
    if documents != 1 {
        return Err("this file does not hold exactly one document");
    }
    let mut bytes: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    bytes.push(text.len());
    let mut reader = Reader {
        text,
        bytes,
        events: events.into_iter(),
    };
    loop {
        let (event, span) = reader.events.next().ok_or(NOT_YAML)?;
        if !matches!(event, Event::StreamStart | Event::DocumentStart(_)) {
            return reader.node(event, span, 0);
        }
    }
}

/// The labels of a plain `runs-on`.
fn labels_of(node: &Node) -> Option<Vec<&str>> {
    if node.anchored {
        return None;
    }
    match &node.kind {
        Kind::Scalar(value, false) => Some(vec![value]),
        Kind::List(items, _) if !items.is_empty() => items
            .iter()
            .map(|n| match &n.kind {
                Kind::Scalar(value, false) if !n.anchored => Some(value.as_str()),
                _ => None,
            })
            .collect(),
        _ => None,
    }
}

fn classify(job: &Node, runs_on: Option<&Node>, ours: &[String]) -> Status {
    if job.get("uses").is_some() {
        return Status::Manual("calls a reusable workflow: change it there");
    }
    let Some(runs_on) = runs_on else {
        return Status::Manual("has no runs-on");
    };
    if matches!(runs_on.kind, Kind::Map(_)) {
        return Status::Manual("asks for a runner group");
    }
    let Some(labels) = labels_of(runs_on) else {
        return Status::Manual("runs-on is not written as a label or a plain list");
    };
    if labels.iter().any(|l| l.contains("${{")) {
        return Status::Manual("runs-on is an expression (matrix, input, variable)");
    }
    let lower: Vec<String> = labels.iter().map(|l| l.to_lowercase()).collect();
    let ours: Vec<String> = ours.iter().map(|l| l.to_lowercase()).collect();
    if lower.iter().all(|l| ours.contains(l)) {
        return Status::Served;
    }
    if lower
        .iter()
        .any(|l| l.starts_with("windows") || l.starts_with("macos"))
    {
        return Status::Manual("needs Windows or macOS");
    }
    if lower.iter().any(|l| l.contains("arm")) && !ours.iter().any(|l| l.contains("arm")) {
        return Status::Manual("needs another processor architecture");
    }
    if job.get("container").is_some() || job.get("services").is_some() {
        return Status::Manual("uses a container or services: Ruche's jobs have no Docker");
    }
    Status::Replace
}

fn warnings(job: &Node) -> Vec<&'static str> {
    let mut found = Vec::new();
    let Some((_, steps)) = job.get("steps") else {
        return found;
    };
    let Kind::List(steps, _) = &steps.kind else {
        return found;
    };
    let mut add = |w: &'static str| {
        if !found.contains(&w) {
            found.push(w);
        }
    };
    for step in steps {
        if let Some(run) = step.get("run").and_then(|(_, v)| v.text()) {
            let word = |w: &str| {
                run.split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
                    .any(|p| p == w)
            };
            if word("sudo") || word("apt-get") || word("apt") || word("--with-deps") {
                add("installs system packages (sudo, apt, --with-deps): a job has no root");
            }
            if word("docker") {
                add("runs docker: Ruche's jobs have no Docker");
            }
        }
        if let Some(uses) = step.get("uses").and_then(|(_, v)| v.text())
            && (uses.starts_with("docker://") || uses.starts_with("docker/"))
        {
            add("uses a Docker action: Ruche's jobs have no Docker");
        }
    }
    found
}

/// The jobs of a workflow, for runners that answer to `ours`.
pub fn analyze(text: &str, ours: &[String]) -> Result<Vec<Job>, &'static str> {
    let root = parse(text)?;
    let Some((_, jobs)) = root.get("jobs") else {
        return Ok(Vec::new());
    };
    let Kind::Map(jobs) = &jobs.kind else {
        return Err("`jobs` is not a list of jobs");
    };
    Ok(jobs
        .iter()
        .filter_map(|(id, job)| {
            let id = id.text()?.to_string();
            let entry = job.get("runs-on");
            let current = entry.map_or(String::new(), |(_, v)| {
                text[v.range.clone()]
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
            });
            let line = entry.map_or(0, |(k, _)| text[..k.range.start].matches('\n').count() + 1);
            let mut status = classify(job, entry.map(|(_, v)| v), ours);
            // A job whose name could not be sent back by the form is left to the person.
            if status == Status::Replace && !valid_job_id(&id) {
                status = Status::Manual("its name is not a valid job id");
            }
            Some(Job {
                id,
                current,
                line,
                status,
                warnings: warnings(job),
            })
        })
        .collect())
}

fn valid_job_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The labels as a YAML list on one line.
pub fn yaml_list(labels: &[String]) -> String {
    let items: Vec<String> = labels
        .iter()
        .map(|l| {
            let plain = l.starts_with(|c: char| c.is_ascii_alphabetic())
                && l.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                && !["true", "false", "null", "yes", "no", "on", "off"]
                    .contains(&l.to_lowercase().as_str());
            if plain {
                l.clone()
            } else {
                format!("\"{}\"", l.replace('\\', "\\\\").replace('"', "\\\""))
            }
        })
        .collect();
    format!("[{}]", items.join(", "))
}

/// Whether two documents are the same, except the `runs-on` of the jobs in `changed`, which must
/// now be exactly `labels`.
fn same_except(
    old: &Node,
    new: &Node,
    path: &mut Vec<String>,
    changed: &[String],
    labels: &[String],
) -> bool {
    if path.len() == 3 && path[0] == "jobs" && path[2] == "runs-on" && changed.contains(&path[1]) {
        return labels_of(new).is_some_and(|l| l.iter().eq(labels.iter()));
    }
    match (&old.kind, &new.kind) {
        (Kind::Scalar(a, x), Kind::Scalar(b, y)) => a == b && x == y,
        (Kind::Alias, Kind::Alias) => true,
        (Kind::List(a, _), Kind::List(b, _)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b)
                    .all(|(a, b)| same_except(a, b, path, changed, labels))
        }
        (Kind::Map(a), Kind::Map(b)) => {
            a.len() == b.len()
                && a.iter().zip(b).all(|((ka, va), (kb, vb))| {
                    if !same_except(ka, kb, &mut Vec::new(), &[], labels) {
                        return false;
                    }
                    path.push(ka.text().unwrap_or("").to_string());
                    let same = same_except(va, vb, path, changed, labels);
                    path.pop();
                    same
                })
        }
        _ => false,
    }
}

/// `text` with the `runs-on` of the chosen jobs set to `labels`. Refused as a whole when one of
/// them cannot be changed safely.
pub fn rewrite(text: &str, chosen: &[String], labels: &[String]) -> Result<String, &'static str> {
    if labels.is_empty() {
        return Err("Ruche has no runner label to put there");
    }
    let found = analyze(text, labels)?;
    let all_can = chosen.iter().all(|id| {
        found
            .iter()
            .any(|j| &j.id == id && j.status == Status::Replace)
    });
    if !all_can {
        return Err("a chosen job cannot be changed automatically");
    }
    let root = parse(text)?;
    let jobs = root.get("jobs").ok_or(NOT_YAML)?.1;
    let list = yaml_list(labels);
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    for id in chosen {
        let (key, value) = jobs
            .get(id)
            .and_then(|(_, job)| job.get("runs-on"))
            .ok_or(NOT_YAML)?;
        let edit = match value.kind {
            // A list written one item per line becomes a list on the line of the key.
            Kind::List(_, false) => {
                let colon = key.range.end
                    + text[key.range.end..value.range.start]
                        .find(':')
                        .ok_or(NOT_YAML)?;
                (colon + 1..value.range.end, format!(" {list}"))
            }
            _ => (value.range.clone(), list.clone()),
        };
        if text[edit.0.clone()].contains('#') {
            return Err("a comment sits inside a runs-on: change it by hand");
        }
        edits.push(edit);
    }
    edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
    let mut out = text.to_string();
    for (range, with) in edits {
        out.replace_range(range, &with);
    }
    let new = parse(&out)?;
    if !same_except(&root, &new, &mut Vec::new(), chosen, labels) {
        return Err("the change would alter more than runs-on: change it by hand");
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
