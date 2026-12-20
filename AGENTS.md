# AGENTS.md (Rust workspace)

Independent Rust re-creation of a Telegram-backed virtual drive for Windows (Rust-TeleFS).
Plan: `docs/RECRIACAO-RUST.md`. The legacy JavaScript tree (`src/`, `main.js`, ...) is a behavior map only:
read it for requirements, never copy code, tests, texts or assets, never modify or delete it.

## Layout
- `crates/core` (`telefs-core`): library, no network, no Windows-only APIs. Modules: `error`, `path`, `db`,
  `catalog`, `storage`, `cache`, `queue`, `volume`.
- Future crates (agent, desktop, telegram adapter, WinFsp adapter) live under `crates/` and depend on core.

## Gates (all must pass before a commit is called done)
```
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release
cargo deny check licenses   # when cargo-deny is installed
```

## Rules
- Every bug fix ships with a regression test that failed first (RED -> GREEN); never skip or weaken tests.
- Dirty (not yet remotely confirmed) data is never evicted or dropped silently.
- Never touch drive T: or real Telegram data from tests; tests use `MemoryStorage` and temp dirs.
- No global lock held across `.await`. Keep unsafe code to reviewed FFI only.
- Build outputs and caches go to `E:` (`CARGO_HOME`, `CARGO_TARGET_DIR`), nothing new on `C:`.
- Commits in English, one `Co-Authored-By` line per agent author.
