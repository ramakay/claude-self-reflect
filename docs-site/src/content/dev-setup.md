---
title: Development Setup
---

## Prerequisites

- Stable Rust toolchain.
- macOS (Apple Silicon) or Linux
- Git

## Build

```bash
git clone https://github.com/ramakay/claude-self-reflect.git
cd claude-self-reflect/csr-engine
cargo build --release
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt -- --check
```

## Tests

```bash
cargo test               # Default Rust tests for this target
cargo test --lib          # Unit only
cargo test --test hooks_integration  # Hooks
cargo test --test integration weak_band   # Specific
```

## Workflow

1. Create a branch for the change. Pull requests targeting `main` run the CI workflow.
2. Make changes
3. `cargo test` - all must pass
4. `cargo clippy --all-targets -- -D warnings` - zero warnings
5. `cargo fmt` - clean formatting
6. Submit PR

## License

MIT. See [LICENSE](https://github.com/ramakay/claude-self-reflect/blob/main/LICENSE).
