//! Repository allowlist, branch protection, input validation, and JSONL audit logging.

use crate::json::{self, Json};
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_FILE_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone)]
pub struct Policy {
    pub allowed_repos: Vec<String>,
    pub access_level: String, // "read" or "write_branch"
    pub protected_branches: Vec<String>,
    pub audit_log_path: Option<PathBuf>,
    /// The policy file in use, if any.
    pub source: Option<PathBuf>,
}

const HOME_POLICY: &str = "~/.repo-gate-mcp/policy.json";

/// Creates the policy in the home folder, or returns `false` if there already is one.
pub fn init() -> Result<(PathBuf, bool), String> {
    let path = expand_tilde(HOME_POLICY);
    if !path.is_absolute() {
        return Err("cannot find your home folder; use --policy-file instead".to_string());
    }
    let fail = |e: std::io::Error| format!("cannot create '{}': {}", path.display(), e);
    fs::create_dir_all(path.parent().expect("has a parent")).map_err(fail)?;
    match OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(mut f) => f
            .write_all(include_bytes!("../policy.example.json"))
            .map_err(fail)?,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok((path, false)),
        Err(e) => return Err(fail(e)),
    }
    Ok((path, true))
}

/// The first file that exists. One that cannot be checked counts as existing, so that reading it
/// reports the problem instead of a later file being used without a word.
fn first_existing(candidates: Vec<PathBuf>) -> Option<PathBuf> {
    candidates
        .into_iter()
        .find(|p| p.try_exists().unwrap_or(true))
}

impl Policy {
    /// Loads the policy and fails closed: an unreadable or invalid policy is an error, never a
    /// silent fallback. With nothing configured, no repository is allowed and access is read-only.
    pub fn load(
        policy_file_override: Option<&str>,
        allowed_override: Option<&str>,
        read_only: bool,
    ) -> Result<Self, String> {
        let explicit = policy_file_override.map(PathBuf::from).or_else(|| {
            env::var("REPO_GATE_POLICY_FILE")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from)
        });
        let candidate = explicit.or_else(|| {
            // The home folder comes first: a client may start this program inside a repository, and
            // a policy.json in there must not replace the user's own limits.
            let in_home = Some(expand_tilde(HOME_POLICY)).filter(|p| p.is_absolute());
            let in_cwd = env::current_dir().ok().map(|d| d.join("policy.json"));
            let beside_exe = env::current_exe()
                .ok()
                .and_then(|e| e.parent().map(|p| p.join("policy.json")));
            first_existing([in_home, in_cwd, beside_exe].into_iter().flatten().collect())
        });
        let file_json = match &candidate {
            Some(p) => {
                let raw = fs::read_to_string(p)
                    .map_err(|e| format!("cannot read policy file '{}': {}", p.display(), e))?;
                Some(
                    parse_policy_file(&raw)
                        .map_err(|e| format!("invalid policy file '{}': {}", p.display(), e))?,
                )
            }
            None => None,
        };

        let allowed_repos = if let Some(ov) = allowed_override {
            split_csv(ov)
        } else if let Ok(ev) = env::var("ALLOWED_REPOS") {
            split_csv(&ev)
        } else if let Some(arr) = file_json
            .as_ref()
            .and_then(|j| j.get("allowed_repos"))
            .and_then(|v| v.as_array())
        {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect()
        } else {
            Vec::new()
        };

        // Validate the configured level even when --read-only overrides it.
        let configured_level = if let Ok(ev) = env::var("ACCESS_LEVEL") {
            parse_access_level(&ev)?
        } else if let Some(s) = file_json
            .as_ref()
            .and_then(|j| j.get("access_level"))
            .and_then(|v| v.as_str())
        {
            parse_access_level(s)?
        } else {
            "read".to_string()
        };
        let access_level = if read_only {
            "read".to_string()
        } else {
            configured_level
        };

        let mut protected_branches: Vec<String> = if let Ok(ev) = env::var("PROTECTED_BRANCHES") {
            split_csv(&ev)
                .into_iter()
                .map(|s| s.to_ascii_lowercase())
                .collect()
        } else if let Some(arr) = file_json
            .as_ref()
            .and_then(|j| j.get("protected_branches"))
            .and_then(|v| v.as_array())
        {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.trim().to_ascii_lowercase()))
                .filter(|s| !s.is_empty())
                .collect()
        } else {
            vec!["main".to_string(), "master".to_string()]
        };
        if protected_branches.is_empty() {
            protected_branches = vec!["main".to_string(), "master".to_string()];
        }

        let raw_audit = env::var("REPO_GATE_AUDIT_LOG")
            .ok()
            .or_else(|| {
                file_json
                    .as_ref()
                    .and_then(|j| j.get("audit_log_path"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
            })
            .unwrap_or_else(|| "~/.repo-gate-mcp/audit.jsonl".to_string());

        let audit_log_path = if raw_audit.trim().is_empty() {
            None
        } else {
            Some(expand_tilde(raw_audit.trim()))
        };

        Ok(Self {
            allowed_repos,
            access_level,
            protected_branches,
            audit_log_path,
            source: candidate,
        })
    }

    pub fn check_repo_access(
        &self,
        owner: &str,
        repo: &str,
        needs_write: bool,
    ) -> Result<(String, String), String> {
        let o = owner.trim();
        let r = repo.trim();
        if !is_valid_ident(o, 64) || !is_valid_ident(r, 100) {
            return Err("Invalid owner or repository name.".to_string());
        }
        let full = format!("{}/{}", o, r);
        if !self.allowed_repos.iter().any(|p| repo_matches(&full, p)) {
            return Err(format!(
                "Repository '{}' is blocked by ALLOWED_REPOS policy ({}).",
                full,
                self.allowed_repos.join(", ")
            ));
        }
        if needs_write && self.access_level != "write_branch" {
            return Err(format!(
                "Write tool blocked: policy access_level is '{}'.",
                self.access_level
            ));
        }
        Ok((o.to_string(), r.to_string()))
    }

    pub fn is_protected_branch(&self, branch: &str) -> bool {
        // Qualified spellings of a branch ("refs/heads/main", "heads/main") count as the branch.
        let lower = branch.trim().to_ascii_lowercase();
        let unqualified = lower.strip_prefix("refs/").unwrap_or(&lower);
        let short = unqualified.strip_prefix("heads/").unwrap_or(unqualified);
        self.protected_branches
            .iter()
            .any(|p| p == &lower || p == short)
    }

    pub fn audit(&self, tool: &str, repo: &str, outcome: &str, detail: &str) {
        let Some(path) = &self.audit_log_path else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let entry = Json::obj([
            ("unix_ts", Json::Uint(ts)),
            ("tool", Json::Str(truncate_chars(tool, 64))),
            (
                "repo",
                Json::Str(truncate_chars(
                    if repo.is_empty() { "*" } else { repo },
                    160,
                )),
            ),
            ("outcome", Json::Str(outcome.to_string())),
            ("detail", Json::Str(truncate_chars(detail, 300))),
        ]);
        let mut opts = OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        if let Ok(mut file) = opts.open(path) {
            let _ = writeln!(file, "{}", entry.to_compact_string());
        }
    }
}

fn parse_access_level(raw: &str) -> Result<String, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "read" => Ok("read".to_string()),
        "write_branch" => Ok("write_branch".to_string()),
        other => Err(format!(
            "access level must be 'read' or 'write_branch', got '{}'",
            other
        )),
    }
}

fn parse_policy_file(raw: &str) -> Result<Json, String> {
    // Windows PowerShell 5.1 and Notepad may save UTF-8 with a byte-order mark.
    let parsed = json::parse(raw.trim_start_matches('\u{feff}'))?;
    let Json::Object(map) = &parsed else {
        return Err("top level must be a JSON object".to_string());
    };
    for (key, value) in map {
        match key.as_str() {
            "allowed_repos" | "protected_branches" => {
                let ok = value
                    .as_array()
                    .is_some_and(|a| a.iter().all(|v| v.as_str().is_some()));
                if !ok {
                    return Err(format!("'{}' must be an array of strings", key));
                }
            }
            "access_level" => {
                parse_access_level(
                    value
                        .as_str()
                        .ok_or_else(|| "'access_level' must be a string".to_string())?,
                )?;
            }
            "audit_log_path" => {
                if value.as_str().is_none() {
                    return Err("'audit_log_path' must be a string".to_string());
                }
            }
            other => return Err(format!("unknown key '{}'", other)),
        }
    }
    Ok(parsed)
}

fn split_csv(s: &str) -> Vec<String> {
    s.split(',')
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect()
}

fn expand_tilde(p: &str) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\")) {
        if let Some(home) = env::var_os("HOME").or_else(|| env::var_os("USERPROFILE")) {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(p)
}

fn truncate_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

pub fn is_valid_ident(s: &str, max_len: usize) -> bool {
    if s.is_empty() || s.len() > max_len || s.starts_with('-') || s == "." || s == ".." {
        return false;
    }
    s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

pub fn sanitize_repo_path(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim_matches('/');
    if trimmed.len() > 512 || trimmed.contains('\0') || trimmed.contains('\\') {
        return Err("Invalid repository path.".to_string());
    }
    if !trimmed.is_empty() {
        for seg in trimmed.split('/') {
            if seg.is_empty() || seg == "." || seg == ".." {
                return Err("Path traversal segments ('.', '..') are not allowed.".to_string());
            }
        }
    }
    Ok(trimmed.to_string())
}

pub fn validate_branch(raw: &str, label: &str) -> Result<String, String> {
    let b = raw.trim();
    if b.is_empty()
        || b.len() > 120
        || !b.as_bytes()[0].is_ascii_alphanumeric()
        || !b
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'/' | b'-'))
        || b.to_ascii_lowercase().starts_with("refs/")
        || b.contains("..")
        || b.contains("//")
        || b.ends_with('/')
        || b.ends_with(".lock")
    {
        return Err(format!("Invalid {} name: '{}'", label, b));
    }
    Ok(b.to_string())
}

pub fn repo_matches(full_repo: &str, pattern: &str) -> bool {
    let target = full_repo.to_ascii_lowercase();
    let pat = pattern.trim().to_ascii_lowercase();
    if pat.is_empty() {
        return false;
    }
    if pat == "*" {
        return true;
    }
    if let Some(prefix) = pat.strip_suffix("/*") {
        return target.starts_with(&format!("{}/", prefix));
    }
    target == pat
}

/// Creates a new file in the temp directory that only the current user can read (mode 0600 on
/// Unix; the per-user temp directory's ACL on Windows). Never opens an existing file or symlink.
pub fn create_private_temp_file(prefix: &str) -> std::io::Result<(PathBuf, fs::File)> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path = env::temp_dir().join(format!(
        "{}-{}-{}-{}.json",
        prefix,
        std::process::id(),
        nanos,
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts.open(&path)?;
    Ok((path, file))
}

/// Deletes the file when dropped, so early returns do not leave request bodies behind.
pub struct TempFileGuard(pub PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_file_rejects_mistakes() {
        assert!(parse_policy_file(r#"{"allowed_repos":["me/x"],"access_level":"read"}"#).is_ok());
        assert!(parse_policy_file("\u{feff}{\"access_level\":\"read\"}").is_ok());
        for bad in [
            r#"{"access_level":"read-only"}"#,
            r#"{"access_level":"read",}"#,
            r#"{"access_level":true}"#,
            r#"{"allowed_repos":"me/x"}"#,
            r#"{"protected_branch":["main"]}"#,
            "[]",
            "",
        ] {
            assert!(parse_policy_file(bad).is_err(), "accepted {}", bad);
        }
    }

    #[test]
    fn earlier_policy_files_win() {
        let (here, _file) = create_private_temp_file("repo-gate-order").unwrap();
        let missing = here.with_extension("missing");
        let later = PathBuf::from("later.json");
        assert_eq!(
            first_existing(vec![missing.clone(), here.clone(), later]),
            Some(here.clone())
        );
        assert_eq!(first_existing(vec![missing]), None);
        let _ = fs::remove_file(here);
    }

    #[test]
    fn qualified_branch_names_do_not_bypass_protection() {
        let pol = Policy {
            allowed_repos: vec![],
            access_level: "write_branch".into(),
            protected_branches: vec!["main".into()],
            audit_log_path: None,
            source: None,
        };
        for b in ["main", "MAIN", "heads/main", "refs/heads/main", "Refs/Heads/Main"] {
            assert!(pol.is_protected_branch(b), "{} not protected", b);
        }
        assert!(!pol.is_protected_branch("feat/main"));
        assert!(validate_branch("refs/heads/main", "branch").is_err());
        assert!(pol.check_repo_access("any", "repo", false).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn temp_files_are_private_and_removed() {
        use std::os::unix::fs::PermissionsExt;
        let (path, file) = create_private_temp_file("repo-gate-test").unwrap();
        let guard = TempFileGuard(path.clone());
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        drop(guard);
        assert!(!path.exists());
    }
}
