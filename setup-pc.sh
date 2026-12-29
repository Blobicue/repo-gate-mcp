#!/usr/bin/env bash
# Local setup for Linux and macOS: builds the binary, runs the self-test, creates policy.json,
# then checks sign-in. Pass --forgejo (or set FORGEJO_URL / FORGEJO_TOKEN / FORGEJO_TOKEN_FILE)
# to use Forgejo without the GitHub CLI.
set -euo pipefail

use_forgejo=0
for arg in "$@"; do
  case "$arg" in
    --forgejo) use_forgejo=1 ;;
    -h|--help) echo "Usage: ./setup-pc.sh [--forgejo]"; exit 0 ;;
    *) echo "Unknown option: $arg (usage: ./setup-pc.sh [--forgejo])" >&2; exit 2 ;;
  esac
done
if [ -n "${FORGEJO_URL:-}${FORGEJO_TOKEN:-}${FORGEJO_TOKEN_FILE:-}" ]; then
  use_forgejo=1
fi

cd "$(dirname "${BASH_SOURCE[0]}")"
bin=./target/release/antigravity-gh-agent

command -v cargo >/dev/null 2>&1 || { echo "Rust (cargo) is not installed. Install it from https://rustup.rs/" >&2; exit 1; }

echo "Building..."
cargo build --release --locked
"$bin" selftest

if [ ! -f policy.json ]; then
  cp policy.example.json policy.json
  echo "Created policy.json (edit allowed_repos before use)."
fi

if [ "$use_forgejo" = 1 ]; then
  provider=" --provider forgejo"
  if [ -n "${FORGEJO_TOKEN:-}${FORGEJO_TOKEN_FILE:-}" ]; then
    "$bin" auth-status --provider forgejo
  else
    echo "Set FORGEJO_URL and FORGEJO_TOKEN (or FORGEJO_TOKEN_FILE), then run:"
    echo "  $bin auth-status --provider forgejo"
  fi
else
  provider=""
  if ! command -v gh >/dev/null 2>&1; then
    echo "GitHub CLI (gh) is not installed. Install it from https://cli.github.com/, or use --forgejo." >&2
    exit 1
  fi
  # Not `gh auth status`: it fails if any other signed-in account has an expired token.
  if ! gh api user --silent >/dev/null 2>&1; then
    echo "Opening GitHub sign-in in your browser..."
    gh auth login --web --git-protocol https
  fi
  "$bin" auth-status
fi

echo ""
echo "Ready: $bin"
echo "  MCP config:          $bin mcp-config$provider"
echo "  Chat (Gemini):       GEMINI_API_KEY=... $bin chat$provider"
echo "  Chat (local model):  $bin chat$provider --backend local-openai --base-url http://127.0.0.1:8080/v1"
