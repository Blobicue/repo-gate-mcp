# Contributing

Bug reports and small, focused pull requests are welcome. For a larger change, please open an issue first.

Before you open a pull request, run:

```bash
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

Please keep to these rules:

- **No external crates.** Having none keeps the program easy to review.
- **Fail closed.** If a setting or input is unclear, refuse it.
- **Test every change to a limit,** including the case that must be refused.
- **Linux and Windows both have to work,** with Rust 1.79 or newer.
- **No real tokens, names or private repositories** in tests or examples.

To add an MCP client, add an entry to `CLIENTS` in `src/clients.rs` and a row to the table in the README. Link the client's documentation in your pull request.

Contributions are accepted under the [Apache License 2.0](LICENSE).

Changes to how Forgejo is called also need `tests/forgejo_live.py`, which tries every tool on a real, throwaway Forgejo. Its first lines say how to run it.
