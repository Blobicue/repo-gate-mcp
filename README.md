# antigravity-gh-agent

A local MCP server and small terminal agent that gives Claude Code, Codex, Hermes, Antigravity or any other MCP client limited access to your GitHub or self-hosted Forgejo repositories. It is one Rust binary with no external crates.

This is an independent project. It is not affiliated with or endorsed by Google or GitHub.

## What it does

- **GitHub:** uses your existing `gh auth login` session, so you don't create a token by hand. This program never reads or stores the token.
- **Forgejo:** uses a token you supply. Plain `http://` is accepted only for loopback addresses; anything else must be `https://`.
- **Tools:** list repositories, list and read files, search, list pull requests, create a branch, write a file, open a pull request. On Forgejo, search matches file paths only, not file contents.

## Limits it enforces

- **Allowed repositories:** nothing is allowed until you list it.
- **Read-only by default:** writes need `"access_level": "write_branch"`. `--read-only` always wins.
- **Protected branches:** direct commits to `main` and `master` are refused. If your default branch has another name, add it to `protected_branches`.
- **Invalid settings stop the program:** a mistake in `policy.json` is an error, not a fallback.
- **Audit log:** tool calls are appended to `~/.antigravity-github-agent/audit.jsonl`.

In `chat` mode every write asks for confirmation. In `mcp` mode it does not: your MCP client is responsible for asking. Each tool is labelled as read-only or writing so the client can tell them apart. These limits apply only to this program, so also turn on branch protection on the server.

With the default Gemini backend, `chat` sends your prompts and whatever the tools read, including private code, to Google's Gemini API. Use `--backend local-openai` to keep them on your machine.

## Set up

You need [Rust](https://rustup.rs/), and the [GitHub CLI](https://cli.github.com/) for GitHub. HTTPS Forgejo and Gemini also use the system `curl`.

Linux (macOS should work too, but is not tested); add `--forgejo` to skip the GitHub sign-in:

```bash
git clone https://github.com/Blobicue/antigravity-local-github-agent.git
cd antigravity-local-github-agent
./setup-pc.sh
```

Windows PowerShell (add `-Forgejo` to skip the GitHub sign-in):

```powershell
git clone https://github.com/Blobicue/antigravity-local-github-agent.git
cd antigravity-local-github-agent
powershell -ExecutionPolicy Bypass -File .\setup-pc.ps1
```

Then edit `policy.json`:

```json
{
  "allowed_repos": ["your-github-username/*"],
  "access_level": "write_branch",
  "protected_branches": ["main", "master"]
}
```

`policy.json` is read from the current folder, or from beside the binary. The environment variables `ALLOWED_REPOS`, `ACCESS_LEVEL` and `PROTECTED_BRANCHES` override it.

## Connect your client

Edit `policy.json` first, because its values are copied into the output. Then run one of these from the repository folder:

| Client | Run | Then |
|---|---|---|
| Claude Code | `$BIN mcp-config --client claude` | Run the command it prints |
| Codex | `$BIN mcp-config --client codex` | Run the command it prints |
| Hermes | `$BIN mcp-config --client hermes` | Merge the output into `~/.hermes/config.yaml`. If `mcp_servers:` is already there, add only the entry below it |
| Antigravity, Claude Desktop and others | `$BIN mcp-config` | Merge the JSON into the client's MCP config |

`$BIN` is `./target/release/antigravity-gh-agent`, or `.\target\release\antigravity-gh-agent.exe` on Windows, where the printed commands are for PowerShell. If you change `policy.json` later, remove the server from the client and add it again.

## Use

On Windows the binary is `.\target\release\antigravity-gh-agent.exe`.

```bash
BIN=./target/release/antigravity-gh-agent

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

## Test

```bash
cargo test --locked
```

## License

Copyright 2026 Blobicue. Licensed under the [Apache License 2.0](LICENSE).
