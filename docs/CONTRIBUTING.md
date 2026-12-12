# Contributing

Contributions are welcome.

## Ground rules
- Discuss large architectural changes in an issue first.
- Keep changes scoped and explain user impact.
- Do not add hidden system modifications, telemetry, bundled Windows files or undocumented elevation.
- New mutation features require tests for preconditions, captured original state, rollback and failure handling.
- Never present unavailable metrics as measured values.

## Development
Use the Rust stable toolchain (target MSRV 1.95). Run cargo fmt --all -- --check, cargo check --workspace, cargo clippy --workspace --all-targets -- -D warnings and cargo test --workspace.

## Pull requests
Include the problem, implementation summary, test evidence, screenshots for GUI changes, security and rollback analysis for system-facing changes, and documentation updates. Keep pull requests focused.
