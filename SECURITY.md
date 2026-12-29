# Security

repo-gate-mcp controls what coding agents can do to your repositories, so security reports are very welcome.

## Report a problem

Please report it privately: open the **Security** tab of this repository and choose **Report a vulnerability**. Don't open a public issue, and don't include real tokens or private code.

Useful details are the version or commit, your operating system, the policy you used, and the steps to reproduce it. Only the latest version gets fixes.

## What counts

- Reading or changing a repository that is not in `allowed_repos`
- Writing in read-only mode, or committing to a protected branch
- A token appearing in output, logs, temporary files or command-line arguments
- Invalid settings giving more access than intended

## Known limits

These are by design:

- An agent with other tools, such as a shell, can reach your code host without going through this program.
- The program can do whatever your `gh` sign-in or Forgejo token allows. It narrows what the agent can ask for, not what the credential can do. Use a limited Forgejo token and server-side branch protection as well.
- Files in your repositories may contain text that tries to mislead an agent. This program does not filter them.
- In `mcp` mode, asking you before a write is the MCP client's job.
