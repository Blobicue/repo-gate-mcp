//! Forgejo REST API v1 client implementing `GhApi`.
//!
//! Security invariants:
//! - Allows `http://` ONLY for exact loopback (`127.0.0.1`, `localhost`, `[::1]`) using pure
//!   `std::net::TcpStream` (no subprocess).
//! - Rejects non-loopback plaintext `http://` and URL userinfo (`@`) fail-closed.
//! - Uses OS `curl` (`%SystemRoot%\System32\curl.exe` on Windows, `/usr/bin/curl` on Unix)
//!   with `--proto =https --proto-redir =https --config -` for `https://` URLs so the Forgejo
//!   API token is NEVER exposed in process CLI arguments (`ps` / Process Explorer).
//! - Enforces a hard `4 MiB` response body cap and symlink-rejected `--forgejo-token-file` reads.

use crate::gh::{GhApi, ToolError};
use crate::json::{self, Json};
use crate::policy::{create_private_temp_file, TempFileGuard};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MAX_TREE_PAGES: usize = 200;
const MAX_TOKEN_FILE_BYTES: u64 = 4096;

#[derive(Debug, Clone)]
enum Transport {
    LoopbackHttp {
        host: String,
        port: u16,
        base_path: String,
    },
    HttpsCurl {
        base_url: String,
    },
}

#[derive(Clone)]
pub struct ForgejoClient {
    transport: Transport,
    token: String,
}

impl ForgejoClient {
    pub fn new(raw_url: &str, token: String) -> Result<Self, String> {
        let trimmed = raw_url.trim().trim_end_matches('/');
        if trimmed.is_empty() {
            return Err("Forgejo URL must not be empty".to_string());
        }
        let clean_tok = token.trim().to_string();
        if clean_tok.is_empty()
            || clean_tok.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
        {
            return Err(
                "Forgejo API token is missing or invalid (set FORGEJO_TOKEN or --forgejo-token-file)"
                    .to_string(),
            );
        }
        let transport = parse_forgejo_url(trimmed)?;
        Ok(Self {
            transport,
            token: clean_tok,
        })
    }

    pub fn verify_auth(&self) -> Result<(), String> {
        let user = self
            .request("GET", "/user", None)
            .map_err(|e| format!("Forgejo auth failed: {}", e.message))?;
        let login = user.get("login").and_then(|v| v.as_str()).unwrap_or("");
        if login.is_empty() {
            return Err("Forgejo /api/v1/user did not return a login".to_string());
        }
        Ok(())
    }

    fn raw_http(
        &self,
        method: &str,
        api_path_and_query: &str,
        body: Option<&Json>,
    ) -> Result<Json, ToolError> {
        match &self.transport {
            Transport::LoopbackHttp {
                host,
                port,
                base_path,
            } => {
                let full_path = format!("{}/api/v1{}", base_path, api_path_and_query);
                loopback_http_request(host, *port, method, &full_path, &self.token, body)
            }
            Transport::HttpsCurl { base_url } => {
                let full_url = format!("{}/api/v1{}", base_url, api_path_and_query);
                https_curl_request(method, &full_url, &self.token, body)
            }
        }
    }
}

pub fn read_token_file_bounded(path: &Path) -> Result<String, String> {
    let meta = fs::symlink_metadata(path)
        .map_err(|e| format!("cannot stat token file '{}': {}", path.display(), e))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(format!(
            "refusing symlink or non-regular token file '{}'",
            path.display()
        ));
    }
    let f = File::open(path)
        .map_err(|e| format!("cannot open token file '{}': {}", path.display(), e))?;
    let mut buf = Vec::new();
    f.take(MAX_TOKEN_FILE_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("cannot read token file: {}", e))?;
    if buf.len() as u64 > MAX_TOKEN_FILE_BYTES {
        return Err("token file exceeds 4 KiB limit".to_string());
    }
    String::from_utf8(buf).map_err(|_| "token file is not valid UTF-8".to_string())
}

fn parse_forgejo_url(url: &str) -> Result<Transport, String> {
    if url.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err("Forgejo URL contains invalid whitespace or control bytes".to_string());
    }
    if let Some(rest) = url.strip_prefix("http://") {
        let (authority, path_part) = match rest.find('/') {
            Some(idx) => (&rest[..idx], &rest[idx..]),
            None => (rest, ""),
        };
        if authority.contains('@') || authority.contains('?') || authority.contains('#') {
            return Err("Forgejo URL authority must not contain userinfo or query".to_string());
        }
        let (host, port) = split_host_port(authority, 80)?;
        let is_loopback = matches!(host.as_str(), "127.0.0.1" | "localhost" | "[::1]");
        if !is_loopback {
            return Err(format!(
                "Refusing plaintext http:// to non-loopback host '{}'; use https://",
                host
            ));
        }
        let base_path = path_part.trim_end_matches('/').to_string();
        return Ok(Transport::LoopbackHttp {
            host,
            port,
            base_path,
        });
    }
    if let Some(rest) = url.strip_prefix("https://") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        if authority.is_empty() || authority.contains('@') {
            return Err("Invalid https:// Forgejo URL authority".to_string());
        }
        return Ok(Transport::HttpsCurl {
            base_url: url.to_string(),
        });
    }
    Err("Forgejo URL must start with https:// or loopback http://127.0.0.1:<port>".to_string())
}

fn split_host_port(authority: &str, default_port: u16) -> Result<(String, u16), String> {
    if let Some(rest) = authority.strip_prefix('[') {
        let end = rest
            .find(']')
            .ok_or_else(|| "Unclosed IPv6 bracket in Forgejo URL".to_string())?;
        let host = format!("[{}]", &rest[..end]);
        let after = &rest[end + 1..];
        let port = if let Some(p_str) = after.strip_prefix(':') {
            p_str
                .parse::<u16>()
                .map_err(|_| format!("Invalid port '{}'", p_str))?
        } else if after.is_empty() {
            default_port
        } else {
            return Err("Invalid IPv6 host:port in Forgejo URL".to_string());
        };
        return Ok((host, port));
    }
    match authority.rsplit_once(':') {
        Some((h, p)) => {
            let port = p
                .parse::<u16>()
                .map_err(|_| format!("Invalid port '{}'", p))?;
            Ok((h.to_ascii_lowercase(), port))
        }
        None => Ok((authority.to_ascii_lowercase(), default_port)),
    }
}

impl GhApi for ForgejoClient {
    fn request(
        &self,
        method: &str,
        endpoint: &str,
        body: Option<&Json>,
    ) -> Result<Json, ToolError> {
        // 1. Auth user endpoint: normalize Forgejo `full_name` -> `name`
        if method == "GET" && endpoint == "/user" {
            let mut u = self.raw_http("GET", "/user", None)?;
            if let Json::Object(ref mut map) = u {
                if !map.contains_key("name") {
                    if let Some(fn_val) = map.get("full_name").cloned() {
                        map.insert("name".to_string(), fn_val);
                    }
                }
            }
            return Ok(u);
        }

        // 2. List repos: Forgejo knows only `page` and `limit`, and sends at most 50 by default
        if method == "GET" && endpoint.starts_with("/user/repos") {
            let page = endpoint.rsplit_once("&page=").map_or("1", |(_, p)| p);
            return self.raw_http("GET", &format!("/user/repos?limit=50&page={}", page), None);
        }

        // 3. Branch lookup: GET /repos/{o}/{r}/git/ref/heads/{branch} -> /repos/{o}/{r}/branches/{branch}
        if method == "GET" && endpoint.contains("/git/ref/heads/") {
            if let Some((prefix, branch)) = endpoint.split_once("/git/ref/heads/") {
                let fj_ep = format!("{}/branches/{}", prefix, branch);
                let data = self.raw_http("GET", &fj_ep, None)?;
                let sha = data
                    .get("commit")
                    .and_then(|c| c.get("id"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                return Ok(Json::obj([(
                    "object",
                    Json::obj([("sha", Json::Str(sha.to_string()))]),
                )]));
            }
        }

        // 4. Branch creation: POST /repos/{o}/{r}/git/refs -> POST /repos/{o}/{r}/branches
        if method == "POST" && endpoint.ends_with("/git/refs") {
            let prefix = endpoint.trim_end_matches("/git/refs");
            let b = body.ok_or_else(|| ToolError::err("missing branch body"))?;
            let new_ref = b.get("ref").and_then(|v| v.as_str()).unwrap_or("");
            let new_branch = new_ref.strip_prefix("refs/heads/").unwrap_or(new_ref);
            let old_sha = b.get("sha").and_then(|v| v.as_str()).unwrap_or("");
            let fj_body = Json::obj([
                ("new_branch_name", Json::Str(new_branch.to_string())),
                ("old_ref_name", Json::Str(old_sha.to_string())),
            ]);
            let created = self.raw_http("POST", &format!("{}/branches", prefix), Some(&fj_body))?;
            let sha = created
                .get("commit")
                .and_then(|c| c.get("id"))
                .and_then(|v| v.as_str())
                .unwrap_or(old_sha);
            return Ok(Json::obj([
                ("ref", Json::Str(format!("refs/heads/{}", new_branch))),
                ("object", Json::obj([("sha", Json::Str(sha.to_string()))])),
            ]));
        }

        // 5. File create vs update: Forgejo uses POST for new files (no sha), PUT for updates (has sha)
        if method == "PUT" && endpoint.contains("/contents/") {
            let has_sha = body
                .and_then(|b| b.get("sha"))
                .and_then(|v| v.as_str())
                .is_some_and(|s| !s.is_empty());
            let fj_method = if has_sha { "PUT" } else { "POST" };
            return self.raw_http(fj_method, endpoint, body);
        }

        // 6. Code search: Forgejo disables repo indexer by default; search recursive git tree paths
        if method == "GET" && endpoint.starts_with("/search/code?") {
            return self.search_repo_paths(endpoint);
        }

        // 7. Pull requests & contents: map `per_page=` -> `limit=`
        let mapped = endpoint.replace("per_page=", "limit=");
        self.raw_http(method, &mapped, body)
    }
}

impl ForgejoClient {
    fn search_repo_paths(&self, endpoint: &str) -> Result<Json, ToolError> {
        let qs = endpoint.strip_prefix("/search/code?").unwrap_or("");
        let mut raw_q = String::new();
        for pair in qs.split('&') {
            if let Some(val) = pair.strip_prefix("q=") {
                raw_q = percent_decode(val);
            }
        }
        let mut owner_repo: Option<(String, String)> = None;
        let mut terms: Vec<String> = Vec::new();
        for tok in raw_q.split_whitespace() {
            if let Some(rr) = tok.strip_prefix("repo:") {
                if let Some((o, r)) = rr.split_once('/') {
                    owner_repo = Some((o.to_string(), r.to_string()));
                }
            } else {
                terms.push(tok.to_ascii_lowercase());
            }
        }
        let Some((owner, repo)) = owner_repo else {
            return Ok(Json::obj([
                ("total_count", Json::Uint(0)),
                ("items", Json::Array(Vec::new())),
            ]));
        };
        let tree_ep = format!(
            "/repos/{}/{}/git/trees/HEAD?recursive=1&per_page=1000",
            crate::gh::url_encode_component(&owner),
            crate::gh::url_encode_component(&repo)
        );
        let mut items = Vec::new();
        // Forgejo sends a large tree in pages and marks all but the last as truncated.
        'pages: for page in 1..=MAX_TREE_PAGES {
            let data = self.raw_http("GET", &format!("{}&page={}", tree_ep, page), None)?;
            let entries = data.get("tree").and_then(|v| v.as_array()).unwrap_or(&[]);
            for e in entries {
                if e.get("type").and_then(|v| v.as_str()) != Some("blob") {
                    continue;
                }
                let path = e.get("path").and_then(|v| v.as_str()).unwrap_or("");
                let lower = path.to_ascii_lowercase();
                if terms.iter().all(|t| lower.contains(t)) {
                    let name = path.rsplit('/').next().unwrap_or(path);
                    items.push(Json::obj([
                        ("path", Json::Str(path.to_string())),
                        ("name", Json::Str(name.to_string())),
                        ("sha", e.get("sha").cloned().unwrap_or(Json::Null)),
                        ("html_url", e.get("url").cloned().unwrap_or(Json::Null)),
                    ]));
                    if items.len() >= 25 {
                        break 'pages;
                    }
                }
            }
            let more = data.get("truncated").and_then(|v| v.as_bool()) == Some(true);
            if !more || entries.is_empty() {
                break;
            }
        }
        Ok(Json::obj([
            ("total_count", Json::Uint(items.len() as u64)),
            ("items", Json::Array(items)),
        ]))
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(hi), Some(lo)) = (hex_nibble(b[i + 1]), hex_nibble(b[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        } else if b[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

fn loopback_http_request(
    host: &str,
    port: u16,
    method: &str,
    path: &str,
    token: &str,
    body: Option<&Json>,
) -> Result<Json, ToolError> {
    let connect_host = if host == "localhost" {
        "127.0.0.1"
    } else if host == "[::1]" {
        "::1"
    } else {
        host
    };
    let addr = if connect_host.contains(':') {
        format!("[{}]:{}", connect_host, port)
    } else {
        format!("{}:{}", connect_host, port)
    };
    let mut stream = TcpStream::connect(&addr)
        .map_err(|e| ToolError::err(format!("Failed connecting to Forgejo at {}: {}", addr, e)))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));

    let payload = body
        .map(|b| b.to_compact_string().into_bytes())
        .unwrap_or_default();

    let mut req = format!(
        "{} {} HTTP/1.1\r\nHost: {}:{}\r\nAuthorization: token {}\r\nAccept: application/json\r\nConnection: close\r\n",
        method, path, host, port, token
    );
    if !payload.is_empty() {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            payload.len()
        ));
    }
    req.push_str("\r\n");

    stream
        .write_all(req.as_bytes())
        .and_then(|_| {
            if !payload.is_empty() {
                stream.write_all(&payload)
            } else {
                Ok(())
            }
        })
        .map_err(|e| ToolError::err(format!("Failed sending Forgejo HTTP request: {}", e)))?;

    let mut raw = Vec::new();
    stream
        .take((MAX_RESPONSE_BYTES + 1) as u64)
        .read_to_end(&mut raw)
        .map_err(|e| ToolError::err(format!("Failed reading Forgejo HTTP response: {}", e)))?;
    if raw.len() > MAX_RESPONSE_BYTES {
        return Err(ToolError::err("Forgejo response exceeded 4 MiB safety cap"));
    }

    let header_end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| ToolError::err("Malformed HTTP response from Forgejo"))?;
    let head_str = String::from_utf8_lossy(&raw[..header_end]);
    let mut lines = head_str.lines();
    let status_line = lines
        .next()
        .ok_or_else(|| ToolError::err("Missing HTTP status line"))?;
    let status_code: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    let mut is_chunked = false;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
            {
                is_chunked = true;
            }
        }
    }

    let body_slice = &raw[header_end + 4..];
    let body_bytes = if is_chunked {
        decode_chunked(body_slice)?
    } else {
        body_slice.to_vec()
    };
    let text = String::from_utf8_lossy(&body_bytes).trim().to_string();

    if !(200..300).contains(&status_code) {
        let short: String = text.chars().take(300).collect();
        return Err(ToolError::err(format!(
            "Forgejo API HTTP {}: {}",
            status_code, short
        )));
    }
    if text.is_empty() {
        return Ok(Json::Object(BTreeMap::new()));
    }
    json::parse(&text).map_err(|e| ToolError::err(format!("Invalid JSON from Forgejo: {}", e)))
}

pub fn decode_chunked(mut data: &[u8]) -> Result<Vec<u8>, ToolError> {
    let mut out = Vec::new();
    loop {
        let crlf = data
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| ToolError::err("Malformed chunked response"))?;
        let size_str = std::str::from_utf8(&data[..crlf])
            .map_err(|_| ToolError::err("Invalid chunk size encoding"))?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let size = usize::from_str_radix(size_str, 16)
            .map_err(|_| ToolError::err("Invalid hex chunk size"))?;
        data = &data[crlf + 2..];
        if size == 0 {
            break;
        }
        if data.len() < size + 2 || out.len().saturating_add(size) > MAX_RESPONSE_BYTES {
            return Err(ToolError::err("Truncated or oversized chunked response"));
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size + 2..];
    }
    Ok(out)
}

fn resolve_curl_exe() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(root) = std::env::var_os("SystemRoot") {
            let cand = PathBuf::from(root).join("System32\\curl.exe");
            if cand.is_file() {
                return cand;
            }
        }
        PathBuf::from("C:\\Windows\\System32\\curl.exe")
    }
    #[cfg(not(windows))]
    {
        for p in ["/usr/bin/curl", "/bin/curl"] {
            let cand = PathBuf::from(p);
            if cand.is_file() {
                return cand;
            }
        }
        PathBuf::from("curl")
    }
}

fn https_curl_request(
    method: &str,
    url: &str,
    token: &str,
    body: Option<&Json>,
) -> Result<Json, ToolError> {
    let curl = resolve_curl_exe();
    let mut cfg = format!(
        "header = \"Authorization: token {}\"\nheader = \"Accept: application/json\"\n",
        token.replace('\\', "\\\\").replace('"', "\\\"")
    );
    let mut tmp_body: Option<TempFileGuard> = None;
    if let Some(b) = body {
        cfg.push_str("header = \"Content-Type: application/json\"\n");
        let (p, mut f) = create_private_temp_file("repo-gate-forgejo")
            .map_err(|e| ToolError::err(format!("temp body file error: {}", e)))?;
        tmp_body = Some(TempFileGuard(p));
        f.write_all(b.to_compact_string().as_bytes())
            .map_err(|e| ToolError::err(format!("write temp body error: {}", e)))?;
    }

    let mut cmd = Command::new(&curl);
    cmd.args([
        "--silent",
        "--show-error",
        "--globoff",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--max-time",
        "30",
        "--max-filesize",
        &MAX_RESPONSE_BYTES.to_string(),
        "-X",
        method,
        "--write-out",
        "\n%{http_code}",
        "--config",
        "-",
    ]);
    if let Some(ref p) = tmp_body {
        cmd.arg("--data-binary").arg(format!("@{}", p.0.display()));
    }
    cmd.arg("--").arg(url);
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| ToolError::err(format!("Failed to launch curl: {}", e)))?;
    if let Some(mut stdin) = child.stdin.take() {
        if let Err(e) = stdin.write_all(cfg.as_bytes()) {
            if e.kind() != ErrorKind::BrokenPipe {
                let _ = child.wait_with_output();
                return Err(ToolError::err(format!("Failed writing curl config: {}", e)));
            }
        }
    }
    let out = child
        .wait_with_output()
        .map_err(|e| ToolError::err(format!("Failed waiting on curl: {}", e)))?;
    drop(tmp_body);
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let short: String = err.chars().take(300).collect();
        return Err(ToolError::err(format!("Forgejo HTTPS error: {}", short)));
    }
    let raw = String::from_utf8_lossy(&out.stdout);
    let (body_txt, code_str) = raw.rsplit_once('\n').unwrap_or(("", raw.trim()));
    let code: u16 = code_str.trim().parse().unwrap_or(0);
    if !(200..300).contains(&code) {
        let short: String = body_txt.chars().take(300).collect();
        return Err(ToolError::err(format!(
            "Forgejo API HTTP {}: {}",
            code, short
        )));
    }
    let trimmed = body_txt.trim();
    if trimmed.is_empty() {
        return Ok(Json::Object(BTreeMap::new()));
    }
    json::parse(trimmed).map_err(|e| ToolError::err(format!("Invalid JSON from Forgejo: {}", e)))
}

/// Reads headers and the whole body. Closing a socket with unread data makes the kernel send a
/// reset, which can destroy the response before the client reads it.
fn read_full_request(s: &mut TcpStream) -> String {
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    let mut data = Vec::new();
    let mut buf = [0u8; 2048];
    loop {
        if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&data[..end]).to_ascii_lowercase();
            let len = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if data.len() >= end + 4 + len {
                break;
            }
        }
        match s.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => data.extend_from_slice(&buf[..n]),
        }
    }
    String::from_utf8_lossy(&data).into_owned()
}

/// Self-test verifying URL safety (rejects non-loopback http://) and live loopback HTTP roundtrip.
pub fn run_forgejo_selftest() -> Result<(), String> {
    if ForgejoClient::new("http://example.com:3000", "tok".into()).is_ok() {
        return Err("Failed to reject non-loopback plaintext http:// Forgejo URL".into());
    }
    if ForgejoClient::new("http://user:pass@127.0.0.1:3000", "tok".into()).is_ok() {
        return Err("Failed to reject userinfo in Forgejo URL".into());
    }

    use std::net::TcpListener;
    use std::thread;

    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();

    let server = thread::spawn(move || {
        for _ in 0..2 {
            if let Ok((mut s, _)) = listener.accept() {
                let req = read_full_request(&mut s);
                let resp_body = if req.starts_with("GET /api/v1/user ") {
                    r#"{"login":"example-user","full_name":"Example User"}"#
                } else if req.starts_with("POST /api/v1/repos/example-user/demo/contents/hi.txt ") {
                    r#"{"commit":{"sha":"abc123"},"content":{"sha":"def456"}}"#
                } else {
                    r#"{"error":"unexpected"}"#
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_body.len(),
                    resp_body
                );
                let _ = s.write_all(resp.as_bytes());
            }
        }
    });

    let client = ForgejoClient::new(&format!("http://127.0.0.1:{}", port), "test-token".into())?;
    let user = client
        .request("GET", "/user", None)
        .map_err(|e| e.message)?;
    if user.get("login").and_then(|v| v.as_str()) != Some("example-user")
        || user.get("name").and_then(|v| v.as_str()) != Some("Example User")
    {
        return Err("Forgejo /user normalization mismatch".into());
    }

    // PUT without sha must translate to POST for Forgejo file creation
    let created = client
        .request(
            "PUT",
            "/repos/example-user/demo/contents/hi.txt",
            Some(&Json::obj([
                ("message", Json::Str("add hi".into())),
                ("branch", Json::Str("feat/test".into())),
                ("content", Json::Str("aGk=".into())),
            ])),
        )
        .map_err(|e| e.message)?;
    if created
        .get("commit")
        .and_then(|c| c.get("sha"))
        .and_then(|v| v.as_str())
        != Some("abc123")
    {
        return Err("Forgejo PUT->POST create translation failed".into());
    }

    let _ = server.join();
    Ok(())
}
