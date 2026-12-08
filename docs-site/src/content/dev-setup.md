# Build and check a contribution

Set up the engine locally and run the checks used to review a change.

## Check the prerequisites

- Stable Rust toolchain.
- macOS (Apple Silicon) or Linux
- Git

## Build the engine

```bash
git clone https://github.com/ramakay/claude-self-reflect.git
cd claude-self-reflect/csr-engine
cargo build --release
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt -- --check
```

## Run the relevant tests

```bash
cargo test               # Default Rust tests for this target
cargo test --lib          # Unit only
cargo test --test hooks_integration  # Hooks
cargo test --test integration weak_band   # Specific
```

## Prepare a change for review

1. Create a branch for the change. Pull requests targeting `main` run the CI workflow.
2. Make changes
3. `cargo test` - all must pass
4. `cargo clippy --all-targets -- -D warnings` - zero warnings
5. `cargo fmt` - clean formatting
6. Submit PR

## Check the release gates

CI shares a locked test archive across shards on each Linux architecture and runs the threaded library suite. For a release, the builder verifies the requested commit and checks its worktree before the locked build. Its own top-level `.csr` and `.agents` directories are excluded from the clean-tree check.

## Check the license

MIT. See [LICENSE](https://github.com/ramakay/claude-self-reflect/blob/main/LICENSE).

## Where to go next

- [Trace the components](#/docs/architecture) to locate the importer, storage and search code for your change.
