#!/usr/bin/env bash
# 1-command local PC bootstrap (Linux / macOS — 100% Pure Rust, 0 Python, 0 crates):
set -euo pipefail

DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "${DIR}"

command -v cargo >/dev/null 2>&1 || { echo "Rust (cargo) is not installed. Install from https://rustup.rs/"; exit 1; }

echo "Building pure-Rust zero-dependency binary..."
cargo build --release
./target/release/antigravity-gh-agent selftest

if [ ! -f "policy.json" ]; then
  cp policy.example.json policy.json
  echo "Created policy.json (edit allowed_repos before use)."
fi

if ! command -v gh >/dev/null 2>&1; then
  echo "GitHub CLI (gh) is not installed. Install from https://cli.github.com/ then run: gh auth login --web"
  exit 1
fi

if ! gh auth status >/dev/null 2>&1; then
  echo "Launching browser GitHub OAuth sign-in (no manual PAT needed)..."
  gh auth login --web --git-protocol https
fi

echo ""
echo "Ready! Native binary: ./target/release/antigravity-gh-agent"
echo "  1. Check GitHub OAuth:    ./target/release/antigravity-gh-agent auth-status"
echo "  2. Print MCP config JSON: ./target/release/antigravity-gh-agent mcp-config"
echo "  3. Chat (Gemini API):     GEMINI_API_KEY=... ./target/release/antigravity-gh-agent chat"
echo "  4. Chat (local model):    ./target/release/antigravity-gh-agent chat --backend local-openai --base-url http://127.0.0.1:8080/v1"
