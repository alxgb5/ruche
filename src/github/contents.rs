//! The workflow files of a repository, and the branch and draft pull request that "Prepare CI"
//! can open. Nothing here writes to a branch that Ruche did not just create, and nothing merges.

use super::{Client, Error};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use reqwest::StatusCode;
use serde::Deserialize;

/// Where GitHub Actions reads workflows from (GitHub's layout, not a setting).
pub const WORKFLOW_DIR: &str = ".github/workflows";
/// Most workflow files read in one repository, and the largest one read.
pub const MAX_FILES: usize = 40;
pub const MAX_BYTES: u64 = 512 * 1024;
/// Every branch Ruche creates starts with this.
pub const BRANCH_PREFIX: &str = "ruche/prepare-ci-";

/// A repository, as far as preparing its CI needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoInfo {
    pub default_branch: String,
    pub private: bool,
}

/// One workflow file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workflow {
    /// Path in the repository.
    pub path: String,
    pub text: String,
    /// Identifier of this content: a write names it, so a file that changed meanwhile is refused.
    pub sha: String,
}

/// What the App may do on the repositories of one account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rights {
    pub read: bool,
    /// Branch, commit to workflow files and pull request are all allowed.
    pub write: bool,
}

fn encode(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

/// GitHub wraps the content on several lines.
fn decode(text: &str) -> Option<Vec<u8>> {
    let packed: String = text.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    STANDARD.decode(packed).ok()
}

/// Percent-encodes what an address may not hold as it is; `/` stays.
pub(crate) fn encode_path(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'/' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// A workflow file name Ruche accepts: nothing that could leave the directory.
fn valid_name(name: &str) -> bool {
    (name.ends_with(".yml") || name.ends_with(".yaml"))
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

impl Client {
    fn repository(&self, repo: &str) -> Result<String, Error> {
        let url = self.repo_url(repo, "")?;
        Ok(url.trim_end_matches('/').to_string())
    }

    async fn get_json<T: serde::de::DeserializeOwned>(&self, url: String) -> Result<T, Error> {
        let (status, _, body) = self.call(self.http.get(url)).await?;
        if status != StatusCode::OK {
            return Err(self.failure(status, &body));
        }
        serde_json::from_slice(&body).map_err(|_| Error::Parse)
    }

    /// Sends JSON and expects `201 Created` or `200 OK`.
    async fn send_json<T: serde::de::DeserializeOwned>(
        &self,
        request: reqwest::RequestBuilder,
        body: serde_json::Value,
    ) -> Result<T, Error> {
        let (status, _, bytes) = self.call(request.json(&body)).await?;
        if status != StatusCode::CREATED && status != StatusCode::OK {
            return Err(self.failure(status, &bytes));
        }
        serde_json::from_slice(&bytes).map_err(|_| Error::Parse)
    }

    pub async fn repo_info(&self, repo: &str) -> Result<RepoInfo, Error> {
        #[derive(Deserialize)]
        struct Wire {
            default_branch: String,
            private: bool,
        }
        let w: Wire = self.get_json(self.repository(repo)?).await?;
        Ok(RepoInfo {
            default_branch: w.default_branch,
            private: w.private,
        })
    }

    /// What the installation of the App on the account `owner` was granted. `None`: no
    /// installation of that account is visible.
    pub async fn rights(&self, owner: &str) -> Result<Option<Rights>, Error> {
        #[derive(Deserialize)]
        struct Page {
            installations: Vec<Installation>,
        }
        #[derive(Deserialize)]
        struct Installation {
            account: Account,
            #[serde(default)]
            permissions: std::collections::HashMap<String, String>,
        }
        #[derive(Deserialize)]
        struct Account {
            login: String,
        }
        let first = format!(
            "{}/user/installations?per_page={}",
            self.base,
            super::PAGE_SIZE
        );
        for page in self.get_pages::<Page>(first).await? {
            if let Some(i) = page
                .installations
                .iter()
                .find(|i| i.account.login.eq_ignore_ascii_case(owner))
            {
                let has = |name: &str, write: bool| {
                    i.permissions
                        .get(name)
                        .is_some_and(|v| v == "write" || (!write && v == "read"))
                };
                return Ok(Some(Rights {
                    read: has("contents", false),
                    write: has("contents", true)
                        && has("workflows", true)
                        && has("pull_requests", true),
                }));
            }
        }
        Ok(None)
    }

    /// The workflow files of `branch`, sorted by name. Files too large or oddly named are named in
    /// the second list and not read.
    pub async fn workflows(
        &self,
        repo: &str,
        branch: &str,
    ) -> Result<(Vec<Workflow>, Vec<String>), Error> {
        #[derive(Deserialize)]
        struct Entry {
            name: String,
            #[serde(rename = "type")]
            kind: String,
            size: u64,
        }
        #[derive(Deserialize)]
        struct File {
            content: String,
            encoding: String,
            sha: String,
        }
        let base = self.repository(repo)?;
        let reference = encode_path(branch).replace('/', "%2F");
        let listing = format!("{base}/contents/{WORKFLOW_DIR}?ref={reference}");
        let mut entries: Vec<Entry> = match self.get_json(listing).await {
            Ok(v) => v,
            // No such directory: no workflow.
            Err(Error::Status(404, _)) => return Ok((Vec::new(), Vec::new())),
            Err(e) => return Err(e),
        };
        entries.retain(|e| {
            e.kind == "file" && (e.name.ends_with(".yml") || e.name.ends_with(".yaml"))
        });
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        let (mut files, mut skipped) = (Vec::new(), Vec::new());
        for entry in entries {
            if !valid_name(&entry.name) || entry.size > MAX_BYTES || files.len() >= MAX_FILES {
                skipped.push(entry.name);
                continue;
            }
            let path = format!("{WORKFLOW_DIR}/{}", entry.name);
            let file: File = self
                .get_json(format!("{base}/contents/{path}?ref={reference}"))
                .await?;
            let text = (file.encoding == "base64")
                .then(|| decode(&file.content))
                .flatten()
                .and_then(|b| String::from_utf8(b).ok());
            match text {
                Some(text) => files.push(Workflow {
                    path,
                    text,
                    sha: file.sha,
                }),
                None => skipped.push(entry.name),
            }
        }
        Ok((files, skipped))
    }

    /// Creates the branch `name` (one of Ruche's) at the head of `from`.
    pub async fn create_branch(&self, repo: &str, name: &str, from: &str) -> Result<(), Error> {
        #[derive(Deserialize)]
        struct Reference {
            object: Object,
        }
        #[derive(Deserialize)]
        struct Object {
            sha: String,
        }
        own_branch(name, from)?;
        let base = self.repository(repo)?;
        let head: Reference = self
            .get_json(format!("{base}/git/ref/heads/{}", encode_path(from)))
            .await?;
        let _: serde_json::Value = self
            .send_json(
                self.http.post(format!("{base}/git/refs")),
                serde_json::json!({ "ref": format!("refs/heads/{name}"), "sha": head.object.sha }),
            )
            .await?;
        Ok(())
    }

    /// Commits the new text of one workflow file to a branch of Ruche's.
    pub async fn commit_workflow(
        &self,
        repo: &str,
        branch: &str,
        default_branch: &str,
        file: &Workflow,
        new_text: &str,
        message: &str,
    ) -> Result<(), Error> {
        own_branch(branch, default_branch)?;
        let name = file.path.strip_prefix(WORKFLOW_DIR).unwrap_or("");
        if !name.strip_prefix('/').is_some_and(valid_name) {
            return Err(Error::Setup("not a workflow file".to_string()));
        }
        let base = self.repository(repo)?;
        let _: serde_json::Value = self
            .send_json(
                self.http.put(format!("{base}/contents/{}", file.path)),
                serde_json::json!({
                    "message": message,
                    "content": encode(new_text.as_bytes()),
                    "sha": file.sha,
                    "branch": branch,
                }),
            )
            .await?;
        Ok(())
    }

    /// Opens a draft pull request and returns its address.
    pub async fn open_draft_pr(
        &self,
        repo: &str,
        head: &str,
        base_branch: &str,
        title: &str,
        body: &str,
    ) -> Result<String, Error> {
        #[derive(Deserialize)]
        struct Created {
            html_url: String,
        }
        own_branch(head, base_branch)?;
        let base = self.repository(repo)?;
        let created: Created = self
            .send_json(
                self.http.post(format!("{base}/pulls")),
                serde_json::json!({
                    "title": title, "head": head, "base": base_branch, "body": body, "draft": true,
                }),
            )
            .await?;
        Ok(created.html_url)
    }
}

/// Refuses to write anywhere but to a branch Ruche names itself.
fn own_branch(branch: &str, default_branch: &str) -> Result<(), Error> {
    if branch == default_branch || !branch.starts_with(BRANCH_PREFIX) {
        return Err(Error::Setup(
            "Ruche only writes to a branch it created for this".to_string(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_wrapped_on_lines_is_read() {
        assert_eq!(
            decode(&encode("é ☕\n".as_bytes())).unwrap(),
            "é ☕\n".as_bytes()
        );
        assert_eq!(decode("Zm9v\nYmFy\n").unwrap(), b"foobar");
        assert!(decode("*").is_none());
    }

    #[test]
    fn only_a_branch_of_ruche_is_written_to() {
        assert!(own_branch("ruche/prepare-ci-0a1b", "main").is_ok());
        for branch in ["main", "feature", "ruche/other"] {
            assert!(own_branch(branch, "main").is_err(), "{branch}");
        }
        assert!(own_branch("ruche/prepare-ci-x", "ruche/prepare-ci-x").is_err());
    }

    #[test]
    fn addresses_and_names_are_kept_inside_the_directory() {
        assert_eq!(encode_path("release/1.x #2"), "release/1.x%20%232");
        assert!(valid_name("ci.yml") && valid_name("e2e-tests_2.yaml"));
        for name in ["../x.yml", "a/b.yml", ".hidden.yml", "a b.yml", "x.sh"] {
            assert!(!valid_name(name), "{name}");
        }
    }
}
