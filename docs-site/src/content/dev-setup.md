# Development setup

Build the engine and run the same checks that CI runs.

## Check the prerequisites

- Stable Rust toolchain.
- macOS (Apple Silicon) or Linux.
- Git.
- Node.js, only if you change the installer.

## Build the engine

```bash
git clone https://github.com/ramakay/claude-self-reflect.git
cd claude-self-reflect/csr-engine
cargo build --release
```

## Run the tests

```bash
cargo test                                # All default tests
cargo test --lib                          # Unit tests only
cargo test --test hooks_integration       # Hooks
cargo test --test integration weak_band   # One group
```

## Prepare a change for review

1. Create a branch.
2. Install the pre-commit hook (see below).
3. Make your changes.
4. Run `cargo test`. All tests must pass.
5. Run `cargo clippy --all-targets -- -D warnings`. Allow no warnings.
6. Run `cargo fmt -- --check`.
7. For installer changes, run `node --test installer/tests/*.test.js` and `npm pack --dry-run` from the repository root.
8. Open a pull request to `main`. CI runs on it.

The pre-commit hook runs formatting, clippy and the tests your staged files need. Install it from the repository root:

```bash
cp .githooks/pre-commit .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit
```

## Check the release gates

CI runs clippy and tests with `--locked`. Tests build with the `gate` profile. CI shares one test archive across shards on each Linux architecture and runs the threaded library suite. For a release, the builder verifies the requested commit and checks its worktree before the locked build. It leaves its own top-level `.csr` and `.agents` folders out of the clean-tree check.

## Check the license

MIT. See [LICENSE](https://github.com/ramakay/claude-self-reflect/blob/main/LICENSE).

## Where to go next

- [Trace the components](#/docs/architecture) to find the importer, storage and search code for your change.
