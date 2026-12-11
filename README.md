# `tooned`

[![License: AGPL-3.0](https://img.shields.io/badge/License-AGPL--3.0--only-blue.svg)](LICENSE)

Transparent TOON re-encoding for AI agent tool output. `tooned` inspects structured payloads (JSON, NDJSON, YAML, TOML, CSV/TSV, XML, MessagePack, CBOR, JSON5) moving through CLI pipelines and agent sessions. When TOON is smaller and round-trips exactly, it replaces the original bytes; otherwise the original passes through unchanged.

## What it does

A uniform array of objects repeats the same keys on every row:

```json
{"users":[{"id":1,"name":"Alice","role":"admin","active":true},...]}
```

TOON lifts the keys into a header once:

```toon
users[4]{id,name,role,active}:
  1,"Alice",admin,true
```

The model reads the TOON header/row layout directly without a `toon -> json` decoding step inside the agent; even when JSON bytes are rewritten into TOON, the model still read and reasoned about the data as if it were the original JSON.

For agents that support replacing tool output (`updatedToolOutput` in Claude Code; plugin/extension result replacement in OpenCode; `continue: false` + `reason` feedback in Codex CLI), the model sees only the TOON for that tool call. For `additionalContext`-only hook surfaces (Devin CLI, Droid), use `tooned wrap -- <cmd>` or `... | tooned pipe` when you want TOON-only output.

## Install

```bash
cargo install tooned
```

Prebuilt binaries will be published on [releases](https://github.com/w0wl0lxd/tooned/releases) once v1 is tagged.

Shell completions and man page:

```bash
tooned completions --shell bash > ~/.local/share/bash-completion/tooned.bash
tooned man | sudo tee /usr/local/share/man/man1/tooned.1 >/dev/null
```

## Quick start

```bash
# Adaptive: emit TOON only when smaller and lossless
curl -s https://api.example.com/users | tooned pipe

# Wrap a command and adaptively convert its stdout
tooned wrap -- gh pr list --json number,title,author

# Force direction
tooned convert data.json --to toon
tooned convert data.toon --to json

# Inspect without writing output
tooned check data.json
tooned token-savings data.json
```

`convert` reads from a file or stdin (`-`) and writes to stdout by default; `--out` writes to a separate file and never overwrites the source.

## Agent wiring

```bash
# Install all supported hooks at once
tooned hook install --all --scope project

# Install per agent (project scope writes `.claude/settings.json`, `.devin/hooks.v1.json`, etc.)
tooned hook install --claude-code --scope project
tooned hook install --codex --mcp
tooned hook install --devin --scope project
tooned hook install --droid --scope project
tooned hook install --opencode --scope project
```

Codex CLI requires approving the hook via `/hooks` before it runs. Devin CLI loads `.devin/hooks.v1.json` automatically.

Inspect or remove installed hooks:

```bash
tooned hook status --all
tooned hook doctor
tooned hook uninstall --claude-code --scope project
```

## How the decision works

For every payload:

1. Detect the format (JSON, NDJSON, YAML, TOML, CSV/TSV, XML, MessagePack, CBOR, JSON5) from `--format-hint`, file extension, or content sniffing.
2. Parse into a structured value.
3. Encode TOON and compact JSON, then compare sizes.
4. Accept TOON only if it beats compact JSON by the configured margin (default 2%) and `decode(encode(x)) == x` exactly.

If any check fails (unsupported input, parse error, >2 MiB default size cap, or round-trip mismatch), the original bytes pass through unchanged.

## Project index

```bash
tooned index .          # scan and cache doc type, shape, and savings per file
tooned index sync .     # re-scan changed files only
tooned index watch .    # watch for changes and run incremental sync
tooned stats --top 10   # ranked savings opportunities
```

The index lives at `.tooned/index.db`. `tooned` adds `.tooned/` to `.gitignore` on first creation unless `--no-gitignore` is used.

## CLI reference

| Command | Purpose |
|---|---|
| `convert <file\|-> [--to toon\|json\|onto\|tron] [--out <path>]` | One-shot conversion |
| `check <file\|-> [--precise] [--json]` | Dry-run format, shape, and savings inspection |
| `token-savings <file\|-> [--json]` | Byte and BPE-token savings report |
| `pipe [--margin <pct>] [--max-bytes <n>] [--out <path>]` | Read stdin, adaptively convert, write stdout or file |
| `wrap -- <command>` | Run command and adaptively convert captured stdout |
| `index [path]` / `sync` / `status` / `show <file>` / `compact` / `watch` | Manage the `.tooned/` SQLite project index |
| `stats [path] [--top N] [--sort-by savings\|count\|recency] [--json]` | Ranked savings report from the index |
| `diff <file> [--context N] [--json]` | Compare original input against its TOON round-trip |
| `lint <file\|-> [--fail-on-warning] [--json]` | Validate TOON syntax, round-trip fidelity, and anti-patterns |
| `hook install\|uninstall\|status\|doctor\|run` | Agent hook management (`--all`, `--scope user\|project`, `--mcp`, `--dry-run`) |
| `mcp serve` | MCP stdio server (`tooned_convert`, `tooned_detect`, `tooned_decode`, `tooned_index_build`, `tooned_index_refresh`, `tooned_stats`) |
| `metrics [--global] <summary\|breakdown\|top\|recent\|export\|reset>` | Inspect or export the local token-savings ledger |
| `heatmap [--global] [--metric tokens\|bytes]` | Terminal savings calendar |
| `dashboard [--global]` | Interactive `ratatui` metrics dashboard |
| `config validate\|init` | Validate or generate a `tooned.toml` config file |
| `completions --shell <bash\|zsh\|fish\|nushell\|elvish\|powershell>` | Generate shell completion scripts |
| `man` | Generate roff man page |

Exit codes: `0` success; `1` runtime or missing-index error; `2` I/O, path, or usage error; `3` decode/parse or diff-mismatch failure; `4` `tooned` binary not found on `PATH` during `hook install`.

### Diagnostics logging

Diagnostics stay silent by default so stdout and stderr contracts remain clean for hooks and pipelines. Set `TOONED_LOG` (preferred) or `RUST_LOG` to enable structured `tracing` output on stderr:

```bash
TOONED_LOG=debug tooned check data.json
TOONED_LOG=tooned=trace tooned index sync .
```

## Architecture

Conversion pipeline (shared across CLI, hooks, and MCP):

```text
input → detect → parse → shape classify → encode TOON / compact JSON
        → compare bytes → round-trip check → return TOON or passthrough
```

Key workspace crates:

- `crates/tooned-core`: dependency-minimal detection and adaptive conversion (`maybe_tooned`), built on `tooned-types`, `tooned-parse`, `tooned-detect`, `tooned-convert`, `tooned-toon`, `tooned-token`, and format crates (`tooned-{json,yaml,toml,csv,xml}`).
- `crates/tooned-index`: `.tooned/index.db` SQLite project index, scanner, and file watcher.
- `crates/tooned-metrics`: local SQLite token-savings ledger.
- `crates/tooned-cli`: `tooned` binary, agent hooks, MCP server, and terminal UI.

## Development

```bash
cargo build --all-features --all-targets
cargo nextest run --all-features
cargo clippy --all-features -- -D warnings
cargo fmt --all -- --check
cargo deny check
cargo vet --locked
```

Stable Rust is the required CI and release gate. `unwrap`, `expect`, `panic!`, and `todo!` are denied workspace-wide (`clippy.toml`, `Cargo.toml`).

With [Nix](https://nixos.org) and [direnv](https://direnv.net): `direnv allow` or `nix develop` activates `mise`, `rustup`, `pkg-config`, and `sccache`; `mise` provides `uv`, `cargo-nextest`, `cargo-deny`, and `cargo-audit`. `rust-toolchain.toml` is the single source of truth for the Rust toolchain.

Contributions: see [`CONTRIBUTING.md`](CONTRIBUTING.md) (DCO sign-off, Conventional Commits).

## Status

Pre-1.0 (`0.1.1`). The conversion pipeline (`maybe_tooned`) is stable; the CLI surface, hook installers, and index schema are actively evolving. Evaluation notes and examples live in [`docs/agents/toon-example.md`](docs/agents/toon-example.md) and [`docs/agents/toon-evidence.md`](docs/agents/toon-evidence.md).

## License

Dual-licensed: AGPL-3.0-only or commercial. See [`LICENSING.md`](LICENSING.md) and [`COMMERCIAL-LICENSE.txt`](COMMERCIAL-LICENSE.txt).
