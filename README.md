# Rigmeld

**Rigmeld** is a cross-platform, brownfield-aware development environment orchestrator written in Rust. It observes your live machine state across native and ecosystem package managers (`scoop`, `winget`, `choco`, `pacman`, `mise`, `uv`, `npm`, `bun`), reconciles it against layered TOML profiles, compiles an inspectable Execution DAG, and applies changes selectively with post-apply verification and an append-only audit ledger.

## Workspace Layout

- `crates/rigmeld-provider-api` — `Provider` trait, capability flags, `LockGroup`, and injectable `CommandRunner`.
- `crates/rigmeld-platform` — OS-specific probes (ordered `PATH` scan, shim provenance, Windows Uninstall Registry, Linux `pacman -Qo` batch ownership, elevation detection, XDG/AppData paths).
- `crates/rigmeld-core` — Domain model, 3-tier Canonical Tool Catalog, layered TOML config & profile resolver, concurrent Discovery Engine, Drift Reconciler, `petgraph` DAG Planner & Migration Sequencer, lock-aware concurrent Executor & Verifier, and Local JSONL Ledger.
- `crates/rigmeld-providers` — Concrete adapters for `scoop`, `winget`, `choco`, `pacman`, `mise`, `uv`, `npm`, and `bun`.
- `crates/rigmeld-cli` — Thin CLI binary (`rigmeld`, short alias `rigm`) with `pretty`, `compact`, and `json` renderers.
- `catalog/` — Embedded built-in canonical tool mappings (`core.toml`, `runtimes.toml`, `cli.toml`).
- `examples/` — Sample layered configuration (`base.toml`, `os/`, `profiles/`).
- `tests/fixtures/` — Recorded real CLI outputs for deterministic golden parser tests.

## Quick Start

```bash
# Build & test
cargo test --workspace

# Inspect the live machine (read-only)
cargo run -p rigmeld-cli -- inspect
cargo run -p rigmeld-cli -- inspect --output json

# Check drift against a profile
cargo run -p rigmeld-cli -- status --config examples/profiles/work-windows.toml

# Preview an execution plan (selective by group / tool / manager / user-only)
cargo run -p rigmeld-cli -- plan --config examples/profiles/work-windows.toml --group cli --user-only

# Dry-run apply
cargo run -p rigmeld-cli -- apply --config examples/profiles/work-windows.toml --dry-run

# Migrate a single tool safely
cargo run -p rigmeld-cli -- migrate ripgrep --to scoop --dry-run

# Run diagnostics (providers, duplicates, PATH shadowing)
cargo run -p rigmeld-cli -- doctor

# Export JSON Schema for IDE autocomplete in TOML manifests
cargo run -p rigmeld-cli -- schema
```

## Development Note

Parts of this codebase were developed with the assistance of LLM coding tools, with architecture, review, and verification guided by the author.
