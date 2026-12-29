//! GitHub client backed by the local `gh` CLI OAuth session (`gh auth login`).

use crate::base64;
use crate::json::{self, Json};
use crate::policy::{sanitize_repo_path, validate_branch, Policy, MAX_FILE_BYTES};
use std::env;
use std::io::{ErrorKind, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

pub const WRITE_TOOLS: &[&str] = &[
    "github_create_branch",
    "github_put_file",
    "github_create_pr",
];

pub fn is_write_tool(name: &str) -> bool {
    WRITE_TOOLS.contains(&name)
}

#[derive(Debug)]
pub struct ToolError {
    pub message: String,
    pub outcome: &'static str, // "denied" or "error"
}

impl ToolError {
    pub fn denied(msg: impl Into<String>) -> Self {
        Self {
            message: msg.into(),
            outcome: "denied",
        }
    }
    pub fn err(msg: impl Into<String>) -> Self {
        Self {
            message: msg.into(),
            outcome: "error",
        }
    }
}

pub trait GhApi {
    fn request(&self, method: &str, endpoint: &str, body: Option<&Json>)
        -> Result<Json, ToolError>;
}

pub struct LiveGhCli {
    gh_exe: PathBuf,
}

impl LiveGhCli {
    pub fn new() -> Self {
        Self {
            gh_exe: resolve_gh_exe(),
        }
    }

    /// Asks GitHub who the active account is. `gh auth status` is not used because it fails when
    /// any other signed-in account has an expired token, even if the active one works.
    pub fn verify_auth(&self) -> Result<(), String> {
        self.request("GET", "/user", None)
            .map(|_| ())
            .map_err(|e| e.message)
    }
}

pub fn resolve_gh_exe() -> PathBuf {
    if let Some(paths) = env::var_os("PATH") {
        let name = if cfg!(windows) { "gh.exe" } else { "gh" };
        for dir in env::split_paths(&paths) {
            if dir.as_os_str().is_empty() || dir == std::path::Path::new(".") {
                continue;
            }
            let cand = dir.join(name);
            if cand.is_file() {
                return cand;
            }
        }
    }
    #[cfg(windows)]
    {
        for var in ["ProgramFiles", "LocalAppData"] {
            if let Some(base) = env::var_os(var) {
                let b = PathBuf::from(base);
                for rel in ["GitHub CLI\\gh.exe", "Programs\\GitHub CLI\\gh.exe"] {
                    let cand = b.join(rel);
                    if cand.is_file() {
                        return cand;
                    }
                }
            }
        }
    }
    PathBuf::from(if cfg!(windows) { "gh.exe" } else { "gh" })
}

impl GhApi for LiveGhCli {
    fn request(
        &self,
        method: &str,
        endpoint: &str,
        body: Option<&Json>,
    ) -> Result<Json, ToolError> {
        let mut cmd = Command::new(&self.gh_exe);
        cmd.args([
            "api",
            "-X",
            method,
            "-H",
            "Accept: application/vnd.github+json",
        ]);
        let payload_bytes = if let Some(b) = body {
            cmd.args(["-H", "Content-Type: application/json", "--input", "-"]);
            Some(b.to_compact_string().into_bytes())
        } else {
            None
        };
        cmd.args(["--", endpoint]);
        cmd.stdin(if payload_bytes.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());

        let mut child = cmd.spawn().map_err(|_| {
            ToolError::err("Failed to launch `gh`. Install GitHub CLI and run `gh auth login`.")
        })?;

        if let Some(bytes) = payload_bytes {
            if let Some(mut stdin) = child.stdin.take() {
                if let Err(e) = stdin.write_all(&bytes) {
                    if e.kind() != ErrorKind::BrokenPipe {
                        let _ = child.wait_with_output();
                        return Err(ToolError::err(format!(
                            "Failed writing payload to gh: {}",
                            e
                        )));
                    }
                }
            }
        }

        let out = child
            .wait_with_output()
            .map_err(|e| ToolError::err(format!("Failed waiting on gh: {}", e)))?;

        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();

        if !out.status.success() {
            let msg = if !stderr.is_empty() { stderr } else { stdout };
            if msg.contains("not logged into any GitHub hosts")
                || msg.contains("gh auth login")
                || msg.contains("HTTP 401")
            {
                return Err(ToolError::err(
                    "GitHub CLI is not authenticated. Run `gh auth login --web` on your PC.",
                ));
            }
            let truncated: String = msg.chars().take(300).collect();
            return Err(ToolError::err(format!("GitHub API error: {}", truncated)));
        }

        if stdout.is_empty() {
            return Ok(Json::obj([]));
        }
        json::parse(&stdout).map_err(|e| ToolError::err(format!("Invalid JSON from gh api: {}", e)))
    }
}

pub fn url_encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(out, "%{:02X}", b);
        }
    }
    out
}

fn encode_repo_path(clean_path: &str) -> String {
    clean_path
        .split('/')
        .map(url_encode_component)
        .collect::<Vec<_>>()
        .join("/")
}

/// 10,000 repositories on GitHub.
const MAX_REPO_PAGES: usize = 100;

pub fn execute_tool<G: GhApi>(
    tool_name: &str,
    args: &Json,
    policy: &Policy,
    api: &G,
) -> Result<Json, ToolError> {
    if tool_name == "github_auth_status" {
        let user = api.request("GET", "/user", None)?;
        let login = user.get("login").and_then(|v| v.as_str()).unwrap_or("");
        let name = user.get("name").cloned().unwrap_or(Json::Null);
        policy.audit(tool_name, "*", "allowed", &format!("login={}", login));
        return Ok(Json::obj([
            ("authenticated", Json::Bool(true)),
            ("login", Json::Str(login.to_string())),
            ("name", name),
            (
                "allowed_repos",
                Json::Array(
                    policy
                        .allowed_repos
                        .iter()
                        .cloned()
                        .map(Json::Str)
                        .collect(),
                ),
            ),
            ("access_level", Json::Str(policy.access_level.clone())),
            (
                "protected_branches",
                Json::Array(
                    policy
                        .protected_branches
                        .iter()
                        .cloned()
                        .map(Json::Str)
                        .collect(),
                ),
            ),
        ]));
    }

    if tool_name == "github_list_repos" {
        let mut filtered = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        // A server may send fewer items per page than asked for, so only a page with nothing new
        // is the end.
        for page in 1..=MAX_REPO_PAGES {
            let raw = api.request(
                "GET",
                &format!(
                    "/user/repos?affiliation=owner,collaborator,organization_member&sort=updated&per_page=100&page={}",
                    page
                ),
                None,
            )?;
            let before = seen.len();
            for r in raw.as_array().unwrap_or(&[]) {
                let full_name = r.get("full_name").and_then(|v| v.as_str()).unwrap_or("");
                if !seen.insert(full_name.to_string()) {
                    continue;
                }
                let owner = r
                    .get("owner")
                    .and_then(|o| o.get("login"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let name = r.get("name").and_then(|v| v.as_str()).unwrap_or("");
                if policy.check_repo_access(owner, name, false).is_err() {
                    continue;
                }
                filtered.push(Json::obj([
                    (
                        "full_name",
                        Json::Str(
                            r.get("full_name")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                        ),
                    ),
                    ("owner", Json::Str(owner.to_string())),
                    ("repo", Json::Str(name.to_string())),
                    (
                        "private",
                        Json::Bool(r.get("private").and_then(|v| v.as_bool()).unwrap_or(false)),
                    ),
                    (
                        "default_branch",
                        Json::Str(
                            r.get("default_branch")
                                .and_then(|v| v.as_str())
                                .unwrap_or("main")
                                .to_string(),
                        ),
                    ),
                    (
                        "updated_at",
                        Json::Str(
                            r.get("updated_at")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                        ),
                    ),
                ]));
            }
            if seen.len() == before {
                break;
            }
        }
        policy.audit(
            tool_name,
            "*",
            "allowed",
            &format!("returned {} repos", filtered.len()),
        );
        return Ok(Json::obj([("repos", Json::Array(filtered))]));
    }

    let owner_in = args.get("owner").and_then(|v| v.as_str()).unwrap_or("");
    let repo_in = args.get("repo").and_then(|v| v.as_str()).unwrap_or("");
    let (owner, repo) = policy
        .check_repo_access(owner_in, repo_in, is_write_tool(tool_name))
        .map_err(|msg| {
            let full = format!("{}/{}", owner_in.trim(), repo_in.trim());
            policy.audit(tool_name, &full, "denied", &msg);
            ToolError::denied(msg)
        })?;

    let full_repo = format!("{}/{}", owner, repo);
    let enc_owner = url_encode_component(&owner);
    let enc_repo = url_encode_component(&repo);

    match tool_name {
        "github_list_tree" => {
            let raw_path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let clean_path = sanitize_repo_path(raw_path).map_err(ToolError::err)?;
            let qs = match args
                .get("ref")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            {
                Some(r) => {
                    let vr = validate_branch(r, "ref").map_err(ToolError::err)?;
                    format!("?ref={}", url_encode_component(&vr))
                }
                None => String::new(),
            };
            let ep = if clean_path.is_empty() {
                format!("/repos/{}/{}/contents{}", enc_owner, enc_repo, qs)
            } else {
                format!(
                    "/repos/{}/{}/contents/{}{}",
                    enc_owner,
                    enc_repo,
                    encode_repo_path(&clean_path),
                    qs
                )
            };
            let data = api.request("GET", &ep, None)?;
            let slice: Vec<&Json> = if let Some(arr) = data.as_array() {
                arr.iter().collect()
            } else {
                vec![&data]
            };
            let entries: Vec<Json> = slice
                .into_iter()
                .map(|i| {
                    Json::obj([
                        ("name", i.get("name").cloned().unwrap_or(Json::Null)),
                        ("path", i.get("path").cloned().unwrap_or(Json::Null)),
                        ("type", i.get("type").cloned().unwrap_or(Json::Null)),
                        ("size", i.get("size").cloned().unwrap_or(Json::Uint(0))),
                        ("sha", i.get("sha").cloned().unwrap_or(Json::Null)),
                    ])
                })
                .collect();
            policy.audit(
                tool_name,
                &full_repo,
                "allowed",
                &format!(
                    "path={} ({} entries)",
                    if clean_path.is_empty() {
                        "/"
                    } else {
                        &clean_path
                    },
                    entries.len()
                ),
            );
            Ok(Json::obj([("entries", Json::Array(entries))]))
        }

        "github_read_file" => {
            let raw_path = args
                .get("path")
                .and_then(|v| v.as_str())
                .ok_or_else(|| ToolError::err("path is required."))?;
            let clean_path = sanitize_repo_path(raw_path).map_err(ToolError::err)?;
            if clean_path.is_empty() {
                return Err(ToolError::err("path is required."));
            }
            let qs = match args
                .get("ref")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            {
                Some(r) => {
                    let vr = validate_branch(r, "ref").map_err(ToolError::err)?;
                    format!("?ref={}", url_encode_component(&vr))
                }
                None => String::new(),
            };
            let ep = format!(
                "/repos/{}/{}/contents/{}{}",
                enc_owner,
                enc_repo,
                encode_repo_path(&clean_path),
                qs
            );
            let data = api.request("GET", &ep, None)?;
            if data.get("type").and_then(|v| v.as_str()) != Some("file") {
                return Err(ToolError::err("Target path is not a regular file."));
            }
            let size = data.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
            if size as usize > MAX_FILE_BYTES {
                return Err(ToolError::err(format!(
                    "File exceeds {} byte safety limit.",
                    MAX_FILE_BYTES
                )));
            }
            let b64 = data.get("content").and_then(|v| v.as_str()).unwrap_or("");
            let bytes = base64::decode(b64).map_err(ToolError::err)?;
            let content = String::from_utf8_lossy(&bytes).into_owned();
            policy.audit(
                tool_name,
                &full_repo,
                "allowed",
                &format!("path={} ({} B)", clean_path, size),
            );
            Ok(Json::obj([
                (
                    "path",
                    data.get("path").cloned().unwrap_or(Json::Str(clean_path)),
                ),
                ("sha", data.get("sha").cloned().unwrap_or(Json::Null)),
                ("size", Json::Uint(size)),
                ("content", Json::Str(content)),
            ]))
        }

        "github_search_code" => {
            let q = args
                .get("query")
                .and_then(|v| v.as_str())
                .map(|s| s.trim())
                .unwrap_or("");
            if q.is_empty() || q.len() > 200 {
                return Err(ToolError::err("query must be 1..=200 characters."));
            }
            let full_q = format!("{} repo:{}/{}", q, owner, repo);
            let ep = format!(
                "/search/code?q={}&per_page=25",
                url_encode_component(&full_q)
            );
            let data = api.request("GET", &ep, None)?;
            let matches: Vec<Json> = data
                .get("items")
                .and_then(|v| v.as_array())
                .map(|items| {
                    items
                        .iter()
                        .map(|i| {
                            Json::obj([
                                ("path", i.get("path").cloned().unwrap_or(Json::Null)),
                                ("name", i.get("name").cloned().unwrap_or(Json::Null)),
                                ("sha", i.get("sha").cloned().unwrap_or(Json::Null)),
                                ("html_url", i.get("html_url").cloned().unwrap_or(Json::Null)),
                            ])
                        })
                        .collect()
                })
                .unwrap_or_default();
            policy.audit(
                tool_name,
                &full_repo,
                "allowed",
                &format!(
                    "q={} ({} hits)",
                    q.chars().take(80).collect::<String>(),
                    matches.len()
                ),
            );
            Ok(Json::obj([
                (
                    "total_count",
                    data.get("total_count").cloned().unwrap_or(Json::Uint(0)),
                ),
                ("matches", Json::Array(matches)),
            ]))
        }

        "github_list_prs" => {
            let state = args.get("state").and_then(|v| v.as_str()).unwrap_or("open");
            if !matches!(state, "open" | "closed" | "all") {
                return Err(ToolError::err("state must be 'open', 'closed', or 'all'."));
            }
            let ep = format!(
                "/repos/{}/{}/pulls?state={}&per_page=30",
                enc_owner, enc_repo, state
            );
            let data = api.request("GET", &ep, None)?;
            let prs: Vec<Json> = data
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .map(|p| {
                            Json::obj([
                                ("number", p.get("number").cloned().unwrap_or(Json::Null)),
                                ("title", p.get("title").cloned().unwrap_or(Json::Null)),
                                ("state", p.get("state").cloned().unwrap_or(Json::Null)),
                                (
                                    "head",
                                    p.get("head")
                                        .and_then(|h| h.get("ref"))
                                        .cloned()
                                        .unwrap_or(Json::Null),
                                ),
                                (
                                    "base",
                                    p.get("base")
                                        .and_then(|b| b.get("ref"))
                                        .cloned()
                                        .unwrap_or(Json::Null),
                                ),
                                ("html_url", p.get("html_url").cloned().unwrap_or(Json::Null)),
                            ])
                        })
                        .collect()
                })
                .unwrap_or_default();
            policy.audit(
                tool_name,
                &full_repo,
                "allowed",
                &format!("state={} ({} PRs)", state, prs.len()),
            );
            Ok(Json::obj([("pull_requests", Json::Array(prs))]))
        }

        "github_create_branch" => {
            let base_branch = validate_branch(
                args.get("base_branch")
                    .and_then(|v| v.as_str())
                    .unwrap_or(""),
                "base_branch",
            )
            .map_err(ToolError::err)?;
            let new_branch = validate_branch(
                args.get("new_branch")
                    .and_then(|v| v.as_str())
                    .unwrap_or(""),
                "new_branch",
            )
            .map_err(ToolError::err)?;
            if policy.is_protected_branch(&new_branch) {
                let msg = format!("Cannot create protected branch '{}'.", new_branch);
                policy.audit(tool_name, &full_repo, "denied", &msg);
                return Err(ToolError::denied(msg));
            }
            let ref_ep = format!(
                "/repos/{}/{}/git/ref/heads/{}",
                enc_owner,
                enc_repo,
                url_encode_component(&base_branch)
            );
            let base_ref = api.request("GET", &ref_ep, None)?;
            let sha = base_ref
                .get("object")
                .and_then(|o| o.get("sha"))
                .and_then(|v| v.as_str())
                .ok_or_else(|| ToolError::err("Base branch SHA not found."))?;
            let body = Json::obj([
                ("ref", Json::Str(format!("refs/heads/{}", new_branch))),
                ("sha", Json::Str(sha.to_string())),
            ]);
            let created = api.request(
                "POST",
                &format!("/repos/{}/{}/git/refs", enc_owner, enc_repo),
                Some(&body),
            )?;
            policy.audit(
                tool_name,
                &full_repo,
                "allowed",
                &format!("{} -> {}", base_branch, new_branch),
            );
            Ok(Json::obj([
                ("ref", created.get("ref").cloned().unwrap_or(Json::Null)),
                (
                    "sha",
                    created
                        .get("object")
                        .and_then(|o| o.get("sha"))
                        .cloned()
                        .unwrap_or(Json::Null),
                ),
            ]))
        }

        "github_put_file" => {
            let branch = validate_branch(
                args.get("branch").and_then(|v| v.as_str()).unwrap_or(""),
                "branch",
            )
            .map_err(ToolError::err)?;
            let clean_path =
                sanitize_repo_path(args.get("path").and_then(|v| v.as_str()).unwrap_or(""))
                    .map_err(ToolError::err)?;
            let content = args
                .get("content")
                .and_then(|v| v.as_str())
                .ok_or_else(|| ToolError::err("content string is required."))?;
            let message = args
                .get("message")
                .and_then(|v| v.as_str())
                .map(|s| s.trim())
                .unwrap_or("");
            if clean_path.is_empty() || message.is_empty() || message.len() > 200 {
                return Err(ToolError::err(
                    "Valid path and 1..=200 char commit message are required.",
                ));
            }
            if content.len() > MAX_FILE_BYTES {
                return Err(ToolError::err(format!(
                    "Content exceeds {} byte limit.",
                    MAX_FILE_BYTES
                )));
            }
            if policy.is_protected_branch(&branch) {
                let msg = format!(
                    "Direct commits to protected branch '{}' are blocked. Create a feature branch and open a PR.",
                    branch
                );
                policy.audit(tool_name, &full_repo, "denied", &msg);
                return Err(ToolError::denied(msg));
            }
            let enc_path = encode_repo_path(&clean_path);
            let check_ep = format!(
                "/repos/{}/{}/contents/{}?ref={}",
                enc_owner,
                enc_repo,
                enc_path,
                url_encode_component(&branch)
            );
            let existing_sha = match api.request("GET", &check_ep, None) {
                Ok(existing) => existing
                    .get("sha")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
                Err(e) if e.message.contains("404") || e.message.contains("Not Found") => None,
                Err(e) => return Err(e),
            };
            let mut map = std::collections::BTreeMap::new();
            map.insert("message".to_string(), Json::Str(message.to_string()));
            map.insert("branch".to_string(), Json::Str(branch.clone()));
            map.insert(
                "content".to_string(),
                Json::Str(base64::encode(content.as_bytes())),
            );
            if let Some(sha) = existing_sha {
                map.insert("sha".to_string(), Json::Str(sha));
            }
            let res = api.request(
                "PUT",
                &format!("/repos/{}/{}/contents/{}", enc_owner, enc_repo, enc_path),
                Some(&Json::Object(map)),
            )?;
            policy.audit(
                tool_name,
                &full_repo,
                "allowed",
                &format!("branch={} path={}", branch, clean_path),
            );
            Ok(Json::obj([
                ("path", Json::Str(clean_path)),
                ("branch", Json::Str(branch)),
                (
                    "commit_sha",
                    res.get("commit")
                        .and_then(|c| c.get("sha"))
                        .cloned()
                        .unwrap_or(Json::Null),
                ),
                (
                    "file_sha",
                    res.get("content")
                        .and_then(|c| c.get("sha"))
                        .cloned()
                        .unwrap_or(Json::Null),
                ),
            ]))
        }

        "github_create_pr" => {
            let title = args
                .get("title")
                .and_then(|v| v.as_str())
                .map(|s| s.trim())
                .unwrap_or("");
            let head = validate_branch(
                args.get("head").and_then(|v| v.as_str()).unwrap_or(""),
                "head",
            )
            .map_err(ToolError::err)?;
            let base = validate_branch(
                args.get("base").and_then(|v| v.as_str()).unwrap_or(""),
                "base",
            )
            .map_err(ToolError::err)?;
            let body_txt: String = args
                .get("body")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .chars()
                .take(8000)
                .collect();
            if title.is_empty() || title.len() > 200 {
                return Err(ToolError::err("PR title must be 1..=200 characters."));
            }
            let payload = Json::obj([
                ("title", Json::Str(title.to_string())),
                ("head", Json::Str(head.clone())),
                ("base", Json::Str(base.clone())),
                ("body", Json::Str(body_txt)),
            ]);
            let pr = api.request(
                "POST",
                &format!("/repos/{}/{}/pulls", enc_owner, enc_repo),
                Some(&payload),
            )?;
            let num = pr.get("number").and_then(|v| v.as_u64()).unwrap_or(0);
            policy.audit(
                tool_name,
                &full_repo,
                "allowed",
                &format!("PR #{} ({} -> {})", num, head, base),
            );
            Ok(Json::obj([
                ("number", pr.get("number").cloned().unwrap_or(Json::Null)),
                (
                    "html_url",
                    pr.get("html_url").cloned().unwrap_or(Json::Null),
                ),
                ("state", pr.get("state").cloned().unwrap_or(Json::Null)),
            ]))
        }

        _ => Err(ToolError::err(format!("Unknown tool: {}", tool_name))),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn fake_gh(name: &str) -> LiveGhCli {
        LiveGhCli {
            gh_exe: PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures")
                .join(name),
        }
    }

    #[test]
    fn an_expired_second_account_does_not_block_the_active_one() {
        assert_eq!(fake_gh("gh-second-account-expired.sh").verify_auth(), Ok(()));
    }

    #[test]
    fn signed_out_users_are_told_to_sign_in() {
        let err = fake_gh("gh-signed-out.sh").verify_auth().unwrap_err();
        assert!(err.contains("gh auth login --web"), "{}", err);
    }
}
