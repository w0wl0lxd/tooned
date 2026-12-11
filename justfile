set shell := ["bash", "-euo", "pipefail", "-c"]
set positional-arguments

export CARGO_TERM_COLOR := "auto"

# List available recipes
default:
    @just --list

# Enable tracked git hooks under .githooks/
[group('setup')]
setup-hooks:
    git config core.hooksPath .githooks
    @chmod +x .githooks/pre-commit .githooks/commit-msg
    @echo "hooks active: core.hooksPath=.githooks"

# Format all workspace crates
[group('quality')]
fmt:
    cargo fmt --all

# Check formatting without modifying files
[group('quality')]
fmt-check:
    cargo fmt --all -- --check

# Type-check all workspace targets and features
[group('quality')]
check:
    cargo check --all-features --all-targets

# Lint workspace production code (matches CI clippy job)
[group('quality')]
clippy:
    cargo clippy --all-features -- -D warnings

# Lint all workspace targets including tests and benchmarks
[group('quality')]
clippy-all:
    cargo clippy --all-targets --all-features -- -D warnings

# Alias for clippy
[group('quality')]
lint: clippy

# Run workspace unit and integration tests with nextest
[group('test')]
test:
    cargo nextest run --workspace --all-features --no-fail-fast

# Run workspace doc tests
[group('test')]
test-doc:
    cargo test --doc --all-features

# Run Criterion benchmarks
[group('test')]
bench:
    cargo bench --all-features -p tooned

# Run the ignored release latency guardrail test
[group('test')]
latency:
    cargo test --release -p tooned --test hot_path_latency -- --ignored

# Generate LCOV code coverage report
[group('test')]
coverage:
    cargo llvm-cov nextest --workspace --all-features --lcov --output-path lcov.info
    @echo "Coverage report generated: lcov.info"

# Build workspace documentation with warnings denied
[group('docs')]
doc:
    RUSTDOCFLAGS="-Dwarnings" cargo doc --no-deps --all-features

# Build all workspace targets (debug)
[group('build')]
build:
    cargo build --all-features

# Build all workspace targets (release)
[group('build')]
build-release:
    cargo build --release --all-features

# Generate shell completions for all supported shells
[group('build')]
completions:
    @mkdir -p target/completions
    cargo run -p tooned -- completions --shell bash > target/completions/tooned.bash
    cargo run -p tooned -- completions --shell zsh > target/completions/tooned.zsh
    cargo run -p tooned -- completions --shell fish > target/completions/tooned.fish
    cargo run -p tooned -- completions --shell elvish > target/completions/tooned.elv
    cargo run -p tooned -- completions --shell powershell > target/completions/tooned.ps1
    @echo "Completions generated in target/completions/"

# Generate the roff man page
[group('build')]
man:
    @mkdir -p target/man
    cargo run -p tooned -- man > target/man/tooned.1
    @echo "Man page generated at target/man/tooned.1"

# Run the tooned CLI with arbitrary arguments
[group('dev')]
run *ARGS:
    cargo run -p tooned -- "$@"

# Run cargo-audit vulnerability check
[group('security')]
audit:
    cargo audit

# Run cargo-deny license, advisory, ban, and source policy checks
[group('security')]
deny:
    cargo deny check

# Run cargo-vet supply-chain verification
[group('security')]
vet:
    cargo vet --locked

# Run all security and supply-chain checks
[group('security')]
security: audit deny vet

# Explain cargo-rail change plan against merge-base
[group('rail')]
rail-plan:
    cargo rail plan --merge-base --explain

# Run cargo-rail CI profile against merge-base
[group('rail')]
rail-run:
    cargo rail run --merge-base --profile ci

# Run cargo-rail build surface against merge-base
[group('rail')]
rail-build:
    cargo rail run --merge-base --surface build -- --all-features --all-targets

# Run cargo-rail test surface against merge-base
[group('rail')]
rail-test:
    cargo rail run --merge-base --surface test

# Run cargo-rail docs surface against merge-base
[group('rail')]
rail-doc:
    cargo rail run --merge-base --surface docs -- --all-features

# Check workspace dependency unification with cargo-rail
[group('rail')]
rail-unify-check:
    cargo rail unify --check

# Apply workspace dependency unification with cargo-rail
[group('rail')]
rail-unify:
    cargo rail unify

# Verify changelog.d fragments via tools/check-changelog.sh
[group('changelog')]
changelog-check:
    ./tools/check-changelog.sh

# Preview unreleased towncrier changelog draft
[group('changelog')]
changelog-preview:
    @if command -v towncrier >/dev/null 2>&1; then \
        towncrier build --draft --version 0.0.0; \
    else \
        uvx --from towncrier towncrier build --draft --version 0.0.0; \
    fi

# Build CHANGELOG.md for a release version
[group('changelog')]
changelog-build version:
    @if command -v towncrier >/dev/null 2>&1; then \
        towncrier build --yes --version "$1"; \
    else \
        uvx --from towncrier towncrier build --yes --version "$1"; \
    fi

# Run local validation gate (fmt, check, clippy, tests, rail unify, changelog)
[group('ci')]
validate: fmt-check check clippy test test-doc rail-unify-check changelog-check

# Run full CI parity gate (validate + docs + security)
[group('ci')]
ci: validate doc security
