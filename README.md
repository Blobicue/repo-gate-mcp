# repo-gate-mcp

Let coding agents work on your GitHub or Forgejo repositories, within limits you set.

repo-gate-mcp is a local MCP server that sits between your agent and your code host. You choose which repositories the agent can see and whether it can write. It can never commit straight to a protected branch, so changes arrive as pull requests for you to review.

It works with Claude Code, Codex, GitHub Copilot, Antigravity, OpenCode and [other clients](#connect-your-client). It is one Rust program with no external crates.

## Example

You ask your agent: *"Fix the typo in the README of me/website."*

1. The agent reads `README.md`. This is allowed, because `me/website` is on your list.
2. It tries to commit the fix to `main`, and is refused:

   ```text
   Direct commits to protected branch 'main' are blocked. Create a feature branch and open a PR.
   ```

3. It creates a branch, commits there and opens a pull request.
4. You review it and decide whether to merge. The agent has no merge tool.

## How it works

```mermaid
flowchart LR
  A["Your coding agent"] -->|MCP, local| B["repo-gate-mcp<br/>checks policy.json"]
  B -->|"gh (your sign-in)"| C["GitHub"]
  B -->|"API token"| D["Forgejo"]
  B --> E["Audit log"]
```

- **GitHub:** requests go through the `gh` program you are already signed in to. repo-gate-mcp never reads or stores that token.
- **Forgejo:** you supply a token. Plain `http://` is accepted only for your own computer; anything else must be `https://`.

## Limits it enforces

- **Allowed repositories:** nothing is allowed until you list it.
- **Read-only by default:** writes need `"access_level": "write_branch"`. `--read-only` always wins.
- **Protected branches:** direct commits to `main` and `master` are refused. If your default branch has another name, add it to `protected_branches`.
- **Invalid settings stop the program:** a mistake in `policy.json` is an error, not a fallback.
- **Audit log:** tool calls are recorded in `~/.repo-gate-mcp/audit.jsonl`.

### What it cannot do

- **It limits only its own tools.** An agent that can also run shell commands could call `gh` or `git` directly. Restrict those in your agent, and turn on branch protection on the server.
- **It does not ask before each write in `mcp` mode.** Your MCP client is responsible for that. Every tool is labelled as read-only or writing so the client can tell them apart. The built-in `chat` mode does ask.

## Tools

The names start with `github_` for both GitHub and Forgejo.

| Tool | What it does | Writes |
|---|---|---|
| `github_auth_status` | Shows the signed-in account and active limits | |
| `github_list_repos` | Lists the repositories you allowed | |
| `github_list_tree` | Lists files in a folder | |
| `github_read_file` | Reads a text file up to 512 KiB | |
| `github_search_code` | Searches code (on Forgejo, file paths only) | |
| `github_list_prs` | Lists pull requests | |
| `github_create_branch` | Creates a branch that is not protected | Yes |
| `github_put_file` | Creates or updates one file on a branch that is not protected | Yes |
| `github_create_pr` | Opens a pull request | Yes |

## Should you use this or GitHub's own server?

[GitHub's official MCP server](https://github.com/github/github-mcp-server) does far more, including issues and Actions, and also has a read-only mode. Choose it if you want broad access to GitHub.

Choose repo-gate-mcp if you want a small set of tools, limits set per repository and branch in one local file, the same setup for Forgejo, or code short enough to read before you trust it.

## Set up

### Download

Get the file for Linux or Windows from the [latest release](https://github.com/Blobicue/repo-gate-mcp/releases/latest) and unpack it. `SHA256SUMS` lists the checksums. Run the program once with `init`, [set your limits](#set-your-limits), and sign in with `gh auth login` if you use GitHub.

The commands in this README use the path of a build from source, `./target/release/repo-gate-mcp`. With a download, use the path of the unpacked program instead. The Windows program is not code-signed, so Windows may show a warning.

### Install with Cargo

```bash
cargo install repo-gate-mcp --locked
repo-gate-mcp init
```

Then use `repo-gate-mcp` wherever this README says `./target/release/repo-gate-mcp`.

### Build from source

You need [Rust](https://rustup.rs/) 1.79 or newer, and the [GitHub CLI](https://cli.github.com/) for GitHub. HTTPS Forgejo and Gemini also use the system `curl`.

Linux (macOS should work too, but is not tested); add `--forgejo` to skip the GitHub sign-in:

```bash
git clone https://github.com/Blobicue/repo-gate-mcp.git
cd repo-gate-mcp
./setup-pc.sh
```

Windows PowerShell (add `-Forgejo` to skip the GitHub sign-in):

```powershell
git clone https://github.com/Blobicue/repo-gate-mcp.git
cd repo-gate-mcp
powershell -ExecutionPolicy Bypass -File .\setup-pc.ps1
```

### Set your limits

Edit `~/.repo-gate-mcp/policy.json`, which `init` and the setup scripts create:

```json
{
  "allowed_repos": ["your-github-username/*"],
  "access_level": "write_branch",
  "protected_branches": ["main", "master"]
}
```

If that file does not exist, `policy.json` is read from the current folder, or from beside the program. The one in your home folder always comes first, so a file inside a repository cannot loosen your limits. `auth-status` shows which file is in use.

The environment variables `ALLOWED_REPOS`, `ACCESS_LEVEL` and `PROTECTED_BRANCHES` override it. `REPO_GATE_POLICY_FILE` and `REPO_GATE_AUDIT_LOG` change where the policy and log are kept.

## Connect your client

Edit `policy.json` first, because its values are copied into the output. Then, from the repository folder, run this with a name from the table:

```bash
./target/release/repo-gate-mcp mcp-config --client claude
```

On Windows use `.\target\release\repo-gate-mcp.exe`; the printed commands are then for PowerShell. The program tells you what to do with the output: either run it as a command, or merge it into the client's config file.

| Client | `--client` |
|---|---|
| Antigravity (default) | `antigravity` |
| Claude Code | `claude` |
| Claude Desktop | `claude-desktop` |
| Cline | `cline` |
| Codex | `codex` |
| Crush | `crush` |
| Cursor | `cursor` |
| DeepSeek Harness (preview) | `deepseek` |
| Gemini CLI | `gemini` |
| GitHub Copilot CLI, and the Copilot harness in VS Code | `copilot` |
| Hermes | `hermes` |
| Kimi Code CLI | `kimi` |
| MiniMax Code | `minimax` |
| OpenCode | `opencode` |
| Qwen Code | `qwen` |
| ZCode | `zcode` |
| Zed | `zed` |

For any other client that starts local (stdio) MCP servers, try the default output. Most use the same `mcpServers` JSON.

Microsoft Copilot and Copilot Studio are not supported. They connect only to servers hosted over HTTP, and this one runs on your own computer.

`~` means your home folder, which is `%USERPROFILE%` on Windows.

Each of these was run with the real client on Linux, Windows or both, except Claude Desktop and VS Code, which have not been tested.

If you change `policy.json` later, update the client's entry too.

## Use

On Windows the binary is `.\target\release\repo-gate-mcp.exe`.

```bash
BIN=./target/release/repo-gate-mcp

$BIN auth-status     # check sign-in and the active policy
$BIN mcp-config      # print MCP client setup (see above)
$BIN mcp             # run as a stdio MCP server
$BIN selftest

GEMINI_API_KEY=... $BIN chat
$BIN chat --backend local-openai --base-url http://127.0.0.1:8080/v1
```

Forgejo:

```bash
export FORGEJO_URL=http://127.0.0.1:3000
export FORGEJO_TOKEN_FILE=/path/to/token   # or FORGEJO_TOKEN
$BIN auth-status --provider forgejo
$BIN mcp-config --provider forgejo --forgejo-token-file /path/to/token
```

### Built-in chat

`chat` is a small terminal agent for trying things out. With the default Gemini backend it sends your prompts and whatever the tools read, including private code, to Google's Gemini API. Use `--backend local-openai` to keep them on your computer.

## Piping requests from PowerShell

MCP clients handle this for you. If you pipe JSON into `mcp` yourself from Windows PowerShell 5.1, it replaces non-ASCII characters with `?` by default. Run this first:

```powershell
$OutputEncoding = New-Object Text.UTF8Encoding $false
```

## What has been tested

- **Linux and Windows:** the build, tests, setup scripts, and real reads and writes on GitHub.
- **Linux only:** every tool on Forgejo 15 and 17, over HTTP and HTTPS, and `chat` with a local model through Ollama.
- **Not tested:** opening a pull request on GitHub (it works on Forgejo), `chat` with a working Gemini API key, and macOS.

## How the code is organised

| File | Purpose |
|---|---|
| `src/policy.rs` | Loads `policy.json`; checks repositories, branches and paths; writes the audit log |
| `src/gh.rs` | The nine tools, and GitHub access through `gh` |
| `src/forgejo.rs` | Translates the same requests for Forgejo |
| `src/mcp.rs` | The MCP server and tool descriptions |
| `src/clients.rs` | Setup output for each client |
| `src/agent.rs` | The `chat` command |
| `src/json.rs`, `src/base64.rs` | Small parsers, so no external crates are needed |
| `src/main.rs` | Command line and self-test |

To report a security problem, see [SECURITY.md](SECURITY.md). To help, see [CONTRIBUTING.md](CONTRIBUTING.md).

## License

Copyright 2026 Blobicue. Licensed under the [Apache License 2.0](LICENSE).

This is an independent project, not affiliated with or endorsed by GitHub, Forgejo, Google or the makers of the clients above.
