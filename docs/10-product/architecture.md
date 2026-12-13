---
id: TCD-0002
title: "Rigmeld Architecture Proposal"
revision: 2
status: draft
---

| Revision | Date       | Summary                          |
| -------- | ---------- | -------------------------------- |
| 0        | 2026-12-13 | Initial Architecture Proposal    |
| 1        | 2026-12-13 | Named the tool Attune            |
| 2        | 2026-12-13 | Renamed tool to Rigmeld (igm) |

# Rigmeld Architecture Proposal

## 1. Executive Summary & Architectural Philosophy

This document proposes the technical architecture for **Rigmeld**, the cross-platform environment provisioning CLI described in [vision.md](file:///E:/Dev/CodeForge/distillery/docs/10-product/vision.md).

The core architectural thesis is to build a **brownfield-aware, resource-oriented state reconciler** distributed as a **single, zero-dependency native binary**. Rather than acting as a linear setup script or a hermetic package manager, the tool operates on an **Observe → Normalize → Diff → Plan → Preview → Execute → Verify** loop that delegates actual installation and lifecycle operations to existing native and ecosystem package managers (`scoop`, `winget`, `choco`, `pacman`, `mise`, `uv`, `npm`, `bun`, and future adapters).

### Mapping Vision Principles to Architectural Decisions

| Vision Principle | Architectural Decision |
| --- | --- |
| **Reality-First (Brownfield-Friendly)** | Every mutating command begins with live machine discovery (manager inventories + `PATH`/registry/filesystem probes) and provenance attribution before computing a diff. |
| **Orchestrator, Not Replacement** | A pluggable **Provider Adapter** layer wraps existing managers behind a uniform capability-driven interface, preserving each manager's native registries and lockfiles. |
| **Cross-Platform, Context-Aware** | A **Canonical Tool Catalog** decouples logical intent (e.g., `ripgrep`) from OS/manager package coordinates, paired with layered configuration profiles (Base → OS → Profile → Local). |
| **Selective & Transparent** | All operations compile into an inspectable **Execution DAG (`ExecutionPlan`)** that can be filtered by tool, group, manager, or privilege level, previewed before execution, and serialized as JSON. |

---

## 2. High-Level System Architecture

The system is structured as a **library-first, layered architecture**. The CLI is a thin presentation shell over a reusable core engine, which allows future frontends (an interactive TUI, a daemon/tray monitor, or an MCP/JSON API) to reuse the exact same discovery, planning, and execution semantics.

```mermaid
flowchart TB
    subgraph Interfaces["User & Automation Interfaces"]
        CLI["CLI Frontend (Human + JSON)"]
        FutureTUI["Future: Interactive TUI / Wizard"]
        FutureAPI["Future: MCP / Automation API"]
    end

    subgraph Core["Core Reconciliation Engine"]
        Config["Config & Profile Resolver"]
        Catalog["Canonical Tool Catalog (Rosetta Stone)"]
        Discovery["Discovery & Provenance Engine"]
        Reconciler["Diff & Drift Reconciler"]
        Planner["DAG Planner & Migration Sequencer"]
        Executor["Concurrent Task Executor"]
        Verifier["Post-Apply Verifier"]
        Ledger["Local State Ledger & Audit Log"]
    end

    subgraph Adapters["Provider & Platform Abstraction Layer"]
        PkgProviders["Package Managers (scoop, winget, choco, pacman)"]
        RuntimeProviders["Runtime & Tool Managers (mise, uv, npm, bun)"]
        OSProbes["OS Probes (PATH, Windows Registry, Symlinks, Shell)"]
        Runner["Command Runner (Subprocess, Locking, Elevation)"]
        FuturePlugins["Future: External / Declarative Plugins"]
    end

    CLI --> Config
    CLI --> Discovery
    CLI --> Planner
    FutureTUI -.-> Core
    FutureAPI -.-> Core

    Config --> Reconciler
    Catalog --> Discovery
    Catalog --> Reconciler
    Discovery --> Reconciler
    Reconciler --> Planner
    Planner --> Executor
    Executor --> Verifier
    Executor --> Ledger
    Verifier --> Discovery

    Discovery --> PkgProviders
    Discovery --> RuntimeProviders
    Discovery --> OSProbes
    Executor --> PkgProviders
    Executor --> RuntimeProviders
    PkgProviders --> Runner
    RuntimeProviders --> Runner
    FuturePlugins -.-> Runner
```

### Layer Responsibilities

1. **Interfaces Layer**: Parses commands, flags, scope filters, and output formats (`pretty`, `compact`, `json`). Handles interactive confirmations and elevation prompts without embedding business logic.
2. **Config & Profile Resolver**: Loads declarative manifests, merges OS and machine-profile overlays, resolves inheritance/variables, and outputs a fully resolved `DesiredState`.
3. **Canonical Tool Catalog**: Maintains bidirectional mappings between logical tool identifiers (e.g., `ripgrep`, `python`, `fd`) and manager-specific package IDs, executable names, and version-probe conventions.
4. **Discovery & Provenance Engine**: Inspects the machine concurrently across all detected managers and OS-level probes (`PATH`, Windows Registry, package ownership lookups) to construct an immutable `MachineSnapshot`.
5. **Diff & Drift Reconciler**: Compares scoped `DesiredState` against `MachineSnapshot`, applying brownfield policies (`managed`, `adopt`, `pin`, `ignore`) to produce a structured `DriftReport`.
6. **DAG Planner & Migration Sequencer**: Translates `DriftReport` items into an ordered dependency graph (`ExecutionPlan`) of atomic steps—handling manager bootstrapping (e.g., install `scoop` before `scoop` packages), bucket/repo prerequisites, and multi-step management-style migrations.
7. **Concurrent Task Executor**: Executes the DAG with manager-aware concurrency controls (e.g., serializing global locks like `pacman` or Windows MSI installers while parallelizing independent user-space installs), streaming progress events.
8. **Post-Apply Verifier & Local Ledger**: Re-probes modified tools to verify expected versions and `PATH` precedence, and appends an audit record to the local state ledger.

---

## 3. Core Domain Model & Data Structures

To support both package orchestration today and broader environment resources tomorrow (dotfiles, environment variables, shell hooks, system settings), the core engine models everything through a **Resource-oriented domain model**, with `PackageResource` as the first-class initial resource type.

```mermaid
classDiagram
    class ResourceSpec {
        +ResourceId id
        +ResourceKind kind
        +Vec~String~ groups
        +ManagementPolicy policy
        +Option~String~ preferred_manager
        +Option~VersionConstraint~ version
        +Map~String, String~ manager_overrides
    }

    class ObservedItem {
        +Option~CanonicalId~ canonical_id
        +String raw_name
        +Option~String~ installed_version
        +ManagementOrigin origin
        +Vec~PathBuf~ binary_paths
        +bool is_active_on_path
        +PrivilegeScope install_scope
    }

    class DriftItem {
        +ResourceId resource_id
        +DriftKind kind
        +Option~ResourceSpec~ desired
        +Vec~ObservedItem~ observed
        +Vec~DiagnosticNote~ notes
    }

    class ExecutionPlan {
        +PlanId id
        +DateTime created_at
        +ScopeFilter scope
        +Vec~PlanStep~ steps
        +Vec~DependencyEdge~ edges
        +bool requires_elevation
    }

    class PlanStep {
        +StepId id
        +StepAction action
        +String provider_id
        +PrivilegeLevel privilege
        +RiskLevel risk
        +Option~RollbackHint~ rollback
    }

    ResourceSpec "1" -- "*" DriftItem : compared against
    ObservedItem "*" -- "*" DriftItem : correlated into
    DriftItem "1" -- "*" PlanStep : generates
    ExecutionPlan "1" *-- "*" PlanStep : contains
```

### 3.1 The Canonical Identity ("Rosetta Stone") Problem

A major source of complexity in multi-manager orchestration is that the same logical tool has different identifiers across ecosystems:

| Canonical ID | Binary Probe | `winget` | `scoop` | `choco` | `pacman` | `mise` |
| --- | --- | --- | --- | --- | --- | --- |
| `ripgrep` | `rg` | `BurntSushi.ripgrep.MSVC` | `ripgrep` | `ripgrep` | `ripgrep` | `ripgrep` |
| `fd` | `fd`, `fdfind` | `sharkdp.fd` | `fd` | `fd` | `fd` | `fd` |
| `nodejs` | `node` | `OpenJS.NodeJS.LTS` | `nodejs-lts` | `nodejs-lts` | `nodejs` | `node` |
| `neovim` | `nvim` | `Neovim.Neovim` | `neovim` | `neovim` | `neovim` | `neovim` |

To solve this cleanly, the **Canonical Tool Catalog** operates in three precedence tiers:
1. **Built-in Catalog**: Embedded, versioned TOML/JSON mappings for common developer tools, runtimes, and CLI utilities.
2. **User / Team Catalog Overlay**: Local or Git-synced mapping files in the user's config repo for internal corporate tools or custom packages.
3. **Inline Manifest Overrides**: Per-tool overrides directly inside the user's manifest when a specific bucket, tap, or custom package ID is required.

During **Discovery**, the catalog performs *reverse resolution*: raw entries returned by `winget list` or `pacman -Q`, as well as executables discovered on `PATH`, are normalized into canonical IDs so the reconciler can detect **duplicates** (e.g., `ripgrep` installed by both `choco` and `scoop`) and **PATH shadowing** (e.g., an IT-installed `python` appearing earlier in `PATH` than `mise`'s shim).

### 3.2 Brownfield Management Policies & Drift Classification

Every declared resource carries an explicit **Management Policy** so brownfield environments remain intentional:

- **`managed` (default)**: The tool must be installed and managed by the resolved target manager. If found under a different manager or unmanaged, the reconciler flags a migration or conflict.
- **`adopt`**: Accept the tool if already present via *any* manager or preinstalled (e.g., corporate-managed Git, Docker Desktop, or Chrome). Only install via the configured fallback manager if completely absent.
- **`pin`**: Like `managed` or `adopt`, but explicitly locks the current version/manager and suppresses upgrade actions.
- **`ignore`**: Explicitly acknowledge an item discovered on the machine and exclude it from drift reports and unmanaged-item warnings.
- **`absent`**: Ensure a tool is *not* installed (useful for cleaning up deprecated or conflicting tools).

**Drift Kinds** surfaced by the reconciler:
- `Missing` — Desired tool is not installed.
- `Outdated` / `VersionMismatch` — Installed version violates desired constraint.
- `WrongManager` — Installed, but managed by a different provider than desired (migration candidate).
- `Duplicate` — Installed simultaneously by two or more managers.
- `Shadowed` — Desired manager's binary is installed, but another binary precedes it on `PATH`.
- `Unmanaged` — Present on the machine (manual install, corporate MSI, OS default) with no known manager ownership.
- `Untracked` — Managed by a known provider on the machine, but not declared in the user's configuration.

---

## 4. Core Workflows & Lifecycles

### 4.1 Brownfield Discovery & Provenance Resolution

Discovery is strictly read-only, runs concurrently across all available providers and OS probes, and attributes every discovered executable to its managing source.

```mermaid
sequenceDiagram
    participant User
    participant Discovery as Discovery Engine
    participant Providers as Manager Adapters (Parallel)
    participant OS as OS Probes (PATH / Registry)
    participant Catalog as Canonical Catalog

    User->>Discovery: inspect / status / plan
    par Query Available Managers
        Discovery->>Providers: detect() & list_installed()
        Providers-->>Discovery: RawPackageInventory[]
    and Inspect OS Environment
        Discovery->>OS: scan_path_ordered() & scan_registry_or_fs()
        OS-->>Discovery: DiscoveredBinary[] & SystemApp[]
    end
    Discovery->>Catalog: normalize_and_correlate(inventories, binaries)
    Catalog-->>Discovery: Canonicalized MachineSnapshot
    Discovery->>Discovery: resolve_provenance() & detect_path_shadowing()
    Discovery-->>User: MachineSnapshot (with provenance & conflicts)
```

**Provenance Heuristics**:
- **Shim & Path Ownership**: Binaries inside `~/scoop/shims` → `scoop`; `~/.local/share/mise/shims` → `mise`; `~/.local/bin` (with uv receipt) → `uv`; `npm prefix -g` → `npm`; `~/.bun/bin` → `bun`.
- **Linux Package Ownership**: For binaries in `/usr/bin` or `/usr/local/bin`, batch query `pacman -Qo` (or future `dpkg -S` / `rpm -qf`) to distinguish system-managed packages from manual copies.
- **Windows Registry & AppX**: Inspect `HKLM`/`HKCU` Uninstall registry keys and correlate `ProductCode` / `InstallLocation` with `winget` and `choco` metadata. Remaining entries (e.g., Intune/SCCM corporate software) are tagged `Unmanaged (System/Enterprise)`.

### 4.2 Selective Plan & Apply Loop

Users can scope any command by `--group`, `--manager`, `--tool`, or `--user-only` (skipping elevated actions).

```mermaid
flowchart LR
    Load["Load Config & Resolve Profile"] --> Filter["Apply Scope Filter (tool/group/manager)"]
    Filter --> Observe["Discover Scoped Machine State"]
    Observe --> Diff["Reconcile Desired vs Observed"]
    Diff --> Plan["Build Execution DAG & Check Privileges"]
    Plan --> Preview["Render Plan Preview (Human / JSON)"]
    Preview --> Confirm{"Approved? (or --yes)"}
    Confirm -- "No / --dry-run" --> Exit["Exit Without Changes"]
    Confirm -- "Yes" --> Exec["Execute DAG (Lock-Aware Parallelism)"]
    Exec --> Verify["Verify State & PATH Precedence"]
    Verify --> Ledger["Write Audit Entry to Local Ledger"]
```

### 4.3 Management Style Migration Workflow

Migrating a tool from one manager to another (e.g., `choco` → `scoop`, or `manual` → `mise`) is inherently riskier than a fresh install because removing the old version before verifying the new one can leave a daily-driver machine broken.

The planner supports two explicit migration strategies depending on whether the source and target managers can coexist on disk:

1. **Install-First (Safe Swap, default for user-space targets like `scoop`/`mise`/`uv`)**:
   Install target → verify target binary/version → uninstall source → refresh shell/PATH → verify active binary on `PATH`.
2. **Uninstall-First (Conflict-Resolving, when source and target collide on shared registry keys or install paths, e.g., `choco` → `winget` for the same MSI)**:
   Preflight check (confirm target package exists in registry & network is reachable) → record rollback metadata → uninstall source → install target → verify active binary.

```mermaid
stateDiagram-v2
    [*] --> Preflight : Validate target availability & privileges
    Preflight --> Aborted : Target unavailable or privilege denied

    Preflight --> InstallTarget : Strategy = Install-First
    InstallTarget --> VerifyTarget : Target install succeeded
    InstallTarget --> Failed : Target install failed (source untouched)
    VerifyTarget --> UninstallSource : Target binary verified
    VerifyTarget --> RollbackTarget : Verification failed
    RollbackTarget --> Failed

    Preflight --> UninstallSourceFirst : Strategy = Uninstall-First
    UninstallSourceFirst --> InstallTargetAfter : Source removed
    UninstallSourceFirst --> Failed : Source removal failed
    InstallTargetAfter --> PostVerify : Target installed
    InstallTargetAfter --> Degraded : Target install failed (emit recovery command)

    UninstallSource --> PostVerify : Source removed
    UninstallSource --> PartialSuccess : Source removal failed (manual cleanup hint)

    PostVerify --> Completed : Active PATH & version verified
    PostVerify --> ShadowWarning : Installed, but PATH shadowed by another binary
    Completed --> [*]
    ShadowWarning --> [*]
    PartialSuccess --> [*]
    Degraded --> [*]
    Failed --> [*]
    Aborted --> [*]
```

For **manual/unmanaged → managed** migrations where no uninstaller exists, the tool refuses to blindly delete unknown files; instead, it installs the target manager version, checks `PATH` precedence, and either removes known user-owned shims (with confirmation) or prints the exact legacy path that must be removed to eliminate shadowing.

---

## 5. Configuration & Profile Architecture

Configuration is stored in **TOML**—chosen for readability, clean Git diffs, comments, and strong deserialization guarantees without YAML's implicit-typing pitfalls.

### 5.1 Layered Resolution Order

```
1. base.toml                  (Universal dev tools, groups, defaults)
2. os/<windows|linux>.toml    (OS-specific manager priority & platform tools)
3. profiles/<name>.toml       (Role-specific: work-windows, private-windows, private-arch)
4. local.toml (gitignored)    (Machine-specific pins, temporary ignores, corporate overrides)
```

Layers merge deterministically: scalars override, maps merge by key, and tool declarations inherit attributes from lower layers unless explicitly overridden or disabled (`enabled = false`).

### 5.2 Example Configuration

**`base.toml`**
```toml
[meta]
schema_version = 1

[tools.ripgrep]
groups = ["cli", "core"]

[tools.fd]
groups = ["cli", "core"]

[tools.python]
groups = ["python", "runtimes"]
version = "3.12"
preferred_manager = "mise"

[tools.ruff]
groups = ["python", "cli"]
preferred_manager = "uv"

[tools.node]
groups = ["js", "runtimes"]
version = "22"
preferred_manager = "mise"

[tools.git]
groups = ["core"]
policy = "adopt" # Accept preinstalled/corporate Git if present
```

**`profiles/work-windows.toml`**
```toml
extends = ["../base.toml", "../os/windows.toml"]

[profile]
name = "work-windows"
allow_elevation = false # Corporate laptop: never attempt admin-only installs

[managers]
# Default priority order when a tool doesn't specify preferred_manager
priority = ["scoop", "mise", "uv", "bun", "winget"]

[managers.scoop]
buckets = ["main", "extras"]

[tools.docker-desktop]
groups = ["containers"]
policy = "adopt" # Managed by corporate IT; detect and verify only

[tools.ripgrep]
# Changing this from "choco" to "scoop" automatically plans a migration
preferred_manager = "scoop"
```

**`profiles/private-arch.toml`**
```toml
extends = ["../base.toml", "../os/linux.toml"]

[profile]
name = "private-arch"
allow_elevation = true

[managers]
priority = ["pacman", "mise", "uv", "bun"]

[tools.neovim]
groups = ["editor", "core"]
preferred_manager = "pacman"
```

---

## 6. Provider (Manager Adapter) Architecture

Every package or runtime manager implements a unified `Provider` trait. Providers declare their capabilities explicitly so the planner never makes brittle assumptions.

### 6.1 Provider Contract

```rust
#[async_trait]
pub trait Provider: Send + Sync {
    fn id(&self) -> &'static str;
    fn capabilities(&self) -> ProviderCapabilities;

    /// Check if the manager itself is installed and healthy on this machine.
    async fn detect(&self, ctx: &RuntimeContext) -> Result<ProviderStatus>;

    /// Return all packages/tools currently managed by this provider.
    async fn list_installed(&self, ctx: &RuntimeContext) -> Result<Vec<RawInstalledPackage>>;

    /// Optional preflight check before destructive migrations.
    async fn check_available(&self, pkg: &PackageRef, ctx: &RuntimeContext) -> Result<Availability>;

    /// Mutating lifecycle operations.
    async fn install(&self, req: &InstallRequest, ctx: &RuntimeContext) -> Result<OperationOutput>;
    async fn upgrade(&self, req: &UpgradeRequest, ctx: &RuntimeContext) -> Result<OperationOutput>;
    async fn uninstall(&self, req: &UninstallRequest, ctx: &RuntimeContext) -> Result<OperationOutput>;

    /// Optional manager-level setup (e.g., adding a scoop bucket or mise plugin).
    async fn ensure_prerequisites(&self, cfg: &ManagerConfig, ctx: &RuntimeContext) -> Result<()>;
}
```

### 6.2 Initial Provider Capability Matrix

| Provider | Platforms | Privilege Model | Concurrency Lock | Version Pinning | Structured List Output |
| --- | --- | --- | --- | --- | --- |
| **`scoop`** | Windows | User-space | Per-provider lock | Limited (`versions` bucket) | JSON (`scoop export`) |
| **`winget`** | Windows | Mixed (User / UAC) | Windows Installer mutex | Yes (`--version`) | JSON (`winget export`) / CLI table |
| **`choco`** | Windows | Admin required | Global lock + MSI mutex | Yes (`--version`) | Delimited (`choco list -r`) |
| **`pacman`** | Arch Linux | Root (`sudo`) | Global DB lock (`/var/lib/pacman/db.lck`) | Discouraged (rolling release) | Clean text (`pacman -Q`) |
| **`mise`** | Win / Linux / macOS | User-space | Per-tool lock | First-class (multi-version) | JSON (`mise ls --json`) |
| **`uv`** | Win / Linux / macOS | User-space | Per-tool lock | Yes (`uv tool install pkg==x.y`) | Text / Receipt files |
| **`npm`** | Win / Linux / macOS | User-space | Per-provider lock | Yes (`pkg@x.y.z`) | JSON (`npm ls -g --json`) |
| **`bun`** | Win / Linux / macOS | User-space | Per-provider lock | Yes (`pkg@x.y.z`) | Text (`bun pm ls -g`) |

### 6.3 Concurrency, Locking & Bootstrap Ordering

- **Bootstrap Edges**: The DAG planner knows that a provider itself can be a tool (e.g., `mise` installed via `scoop` or `pacman`; `uv` installed via `scoop` or standalone installer). Installing `ruff` via `uv` automatically gains a DAG dependency on `ensure_provider(uv)`.
- **Lock Groups**: Providers declare a `LockGroup` (`WindowsInstaller`, `PacmanDb`, `ProviderExclusive`, or `ParallelSafe`). The executor never runs two `WindowsInstaller` tasks (`winget` MSI + `choco` MSI) simultaneously, preventing `ERROR_INSTALL_ALREADY_RUNNING` (`1618`) failures.

---

## 7. Technology Stack

### Primary Recommendation: Rust

| Component | Recommended Crate / Tool | Rationale |
| --- | --- | --- |
| **Language & Runtime** | **Rust** (stable, 2024 edition) | Compiles to a single self-contained native binary for Windows and Linux with **zero runtime dependencies**—critical for bootstrapping fresh or locked-down corporate machines before Python/Node/etc. exist. |
| **CLI & UX** | `clap` (derive), `console`, `indicatif`, `comfy-table` | Industry-standard argument parsing, shell completions, progress spinners, and clean diff/plan tables. |
| **Async & Process Execution** | `tokio` | Lightweight concurrent discovery across 8+ managers and OS probes simultaneously. |
| **Config & Serialization** | `serde`, `toml`, `serde_json`, `schemars` | Type-safe config parsing, JSON output for automation, and auto-generated JSON Schema for IDE autocomplete in user manifests. |
| **DAG & Planning** | `petgraph` | Battle-tested directed acyclic graph representation, topological sorting, and cycle detection for execution plans. |
| **Diagnostics & Logging** | `miette`, `thiserror`, `tracing` | Rich, user-friendly error messages with source spans in config files and structured debug logs (`--verbose`). |
| **OS Integration** | `winreg`, `windows-sys` (Win), `which`, `directories` | Native Windows Registry inspection, `PATH` resolution, and XDG/AppData standard directories. |
| **Future TUI** | `ratatui` + `crossterm` | Natural Rust-native fit for an interactive brownfield triage wizard. |

### Alternatives Considered

- **Go**: Also produces single static binaries and has simple concurrency, making it a strong runner-up. However, Rust's algebraic data types (`enum`s with exhaustive matching) provide stronger compile-time guarantees for complex state machines (reconciliation diffs, migration workflows, capability checks), and its CLI/TUI/Windows-API ecosystem is exceptionally strong.
- **TypeScript (Node/Bun) or Python**: Faster initial prototyping, but creates a bootstrap chicken-and-egg problem on fresh machines or restricted corporate Windows laptops (requiring a bundled runtime or heavy single-file executable wrapper) and weaker OS-level integration for Windows Registry / elevation handling.

---

## 8. Project Structure

A modular **Cargo Workspace** cleanly separates domain logic from OS/provider side effects, enabling deterministic unit testing and straightforward future extensions.

```text
rigmeld/
├── Cargo.toml                        # Workspace root
├── docs/
│   └── 10-product/
│       ├── vision.md
│       └── architecture.md
├── catalog/                          # Built-in canonical tool mappings (embedded at compile time)
│   ├── core.toml
│   ├── runtimes.toml
│   └── cli.toml
├── crates/
│   ├── rigmeld-cli/                   # Thin CLI binary entrypoint (`rigmeld`, short alias `rigm`), commands, human/JSON renderers
│   │   └── src/
│   │       ├── main.rs
│   │       ├── commands/             # inspect, status, plan, apply, migrate, doctor, adopt
│   │       └── render/               # tables, diff views, JSON formatter
│   ├── rigmeld-core/                  # Pure domain model, reconciler, DAG planner, migration engine
│   │   └── src/
│   │       ├── model/                # ResourceSpec, ObservedItem, DriftItem, ExecutionPlan
│   │       ├── config/               # Layered TOML loader, profile resolver, schema export
│   │       ├── catalog/              # Canonical ID resolver & reverse lookup
│   │       ├── discovery/            # Snapshot builder, provenance & shadowing analysis
│   │       ├── reconcile/            # Policy evaluation & drift calculation
│   │       ├── planner/              # DAG construction, bootstrap edges, migration state machine
│   │       ├── executor/             # Lock-aware concurrent runner & post-apply verifier
│   │       └── ledger/               # Local SQLite/JSONL audit log & state tracking
│   ├── rigmeld-provider-api/          # Provider trait, capability flags, CommandRunner trait
│   ├── rigmeld-providers/             # Concrete manager adapters
│   │   └── src/
│   │       ├── scoop.rs
│   │       ├── winget.rs
│   │       ├── choco.rs
│   │       ├── pacman.rs
│   │       ├── mise.rs
│   │       ├── uv.rs
│   │       ├── npm.rs
│   │       └── bun.rs
│   └── rigmeld-platform/              # OS-specific probes (PATH, symlinks, Windows Registry, UAC/sudo)
│       └── src/
│           ├── windows.rs
│           └── linux.rs
└── tests/
    ├── fixtures/                     # Recorded CLI outputs from real managers for golden tests
    └── integration/                  # End-to-end planner & mock-runner scenario tests
```

---

## 9. Cross-Cutting Concerns

### 9.1 Privilege & Enterprise Coexistence
- **No-Admin-First Mode**: On corporate Windows devices (`allow_elevation = false` or `--user-only`), the planner automatically filters out or flags elevated steps rather than failing mid-run with UAC errors.
- **Elevation Batching**: When elevation *is* allowed (e.g., Arch Linux `pacman` or personal Windows `choco`), the planner reports upfront which steps require elevation and executes user-space and elevated batches transparently.
- **Enterprise Respect**: Software detected via Windows Registry / MDM without a user-controlled manager is never mutated unless the user explicitly runs a targeted migration.

### 9.2 Local State Ledger & Idempotency
- Every applied plan writes an append-only audit entry (stored in XDG data dir / `%LOCALAPPDATA%`) recording: timestamp, profile, planned steps, exit codes, and before/after versions.
- The tool **never treats its own ledger as the source of truth for machine state**—live discovery is always authoritative. The ledger is strictly for auditability, distinguishing *what the tool previously installed* from *pre-existing software*, and aiding rollback diagnostics.

### 9.3 Testing Strategy
Because orchestrating real package managers is slow and OS-dependent, testing is structured in three layers:
1. **Pure Domain & Planner Unit Tests**: Test config layering, drift classification, migration step generation, and DAG ordering purely in memory.
2. **Golden Parser & Mock Runner Tests**: All providers invoke external commands through an injected `CommandRunner` trait. Real outputs from `scoop export`, `winget list`, `pacman -Q`, `mise ls --json`, etc. are captured in `tests/fixtures/` to validate parsers and full plan/apply/migration flows deterministically without touching the host OS.
3. **Ephemeral Integration Tests (CI)**: Run real provider smoke tests in Arch Linux containers (`pacman`, `mise`, `uv`, `bun`) and GitHub Actions Windows runners (`scoop`, `winget`, `mise`, `uv`).

### 9.4 Distribution & Bootstrapping
- Distributed as signed prebuilt binaries via GitHub Releases (Windows `x86_64`/`aarch64`, Linux `x86_64`/`aarch64`) plus native packages (`scoop`, `winget`, AUR) once mature.
- A minimal one-line bootstrap command (PowerShell on Windows, `curl | sh` on Linux) downloads the single binary—no admin rights required—so the tool can immediately inspect a fresh or brownfield machine and bootstrap everything else.

---

## 10. Future Evolution & Extensibility Roadmap

A tool that succeeds at unifying package and runtime managers will naturally be pulled toward broader **developer workstation lifecycle management**. The architecture anticipates these expansions so they can be added incrementally without rewriting the core engine.

```mermaid
flowchart LR
    P1["Phase 1: Core Package & Runtime Orchestrator"] --> P2["Phase 2: Interactive TUI & Plugin Providers"]
    P2 --> P3["Phase 3: Multi-Resource Engine (Dotfiles, Env, Shell)"]
    P3 --> P4["Phase 4: Workspace Doctor & Cross-Machine Fleet Sync"]
```

### Predicted Extensions & Built-in Architectural Hooks

1. **Beyond Packages: Dotfiles, Env Vars, Shell Hooks & System Settings**
   - *Prediction*: Managing tools without their configs (`~/.gitconfig`, `starship.toml`, PowerShell `$PROFILE`, `PATH` ordering, systemd user units, Windows Terminal settings) leaves half the environment drifting.
   - *Architectural Hook*: `rigmeld-core` reconciles generic `Resource` items (`ResourceKind::Package` first), allowing future `ResourceKind::ConfigFile` (or a `chezmoi`/`stow` provider adapter), `ResourceKind::EnvVar`, and `ResourceKind::ShellInit` to reuse the exact same layering, diffing, scoping, and DAG execution pipeline.

2. **Interactive Brownfield Triage TUI & Guided Adoption**
   - *Prediction*: On a 3-year-old corporate laptop with 80+ installed tools, editing TOML by hand to decide what to adopt, migrate, or ignore is tedious.
   - *Architectural Hook*: Because `rigmeld-core` is a library decoupled from CLI rendering, a `ratatui`-based interactive wizard (`rigmeld triage`) can sit directly atop `Discovery` and `Config` to let users interactively tag discovered items (`[a]dopt`, `[m]igrate`, `[i]gnore`) and write clean TOML back to their profile.

3. **Additional OSes & User-Defined Provider Plugins**
   - *Prediction*: Users will want `brew` (macOS/Linux), `apt`/`dnf`/`flatpak`, `paru`/`yay` (AUR), `cargo`, `pipx`, `dotnet tool`, or internal corporate artifact managers.
   - *Architectural Hook*: `rigmeld-provider-api` isolates the `Provider` trait. Beyond compiled built-in providers, the engine can later load **declarative TOML command providers** (defining list/install/uninstall commands + regex/JSON parsers) or **JSON-RPC / WASM plugins** without modifying core code.

4. **Project/Workspace-Aware `doctor` Mode**
   - *Prediction*: Users will want to run `rigmeld doctor` inside a Git repository and have it inspect `mise.toml`, `.tool-versions`, `pyproject.toml`, or `package.json` to verify the machine satisfies project requirements without polluting global state.
   - *Architectural Hook*: The `Config & Profile Resolver` can accept transient, read-only workspace overlays merged on top of the active machine profile.

5. **Cross-Machine Snapshots & Fleet Diffing**
   - *Prediction*: Developers with 3+ machines will want to compare their actual environments (`rigmeld diff work-windows.snapshot.json private-arch.snapshot.json`) or share a team baseline.
   - *Architectural Hook*: `MachineSnapshot` is immutable, canonicalized, and JSON-serializable from day one, enabling offline comparison, drift auditing, and team onboarding templates.

6. **OS Snapshot / Restore-Point Integration**
   - *Prediction*: Before risky migrations or system-level updates, users may want automatic safety nets (Btrfs/Snapper snapshots on Arch Linux, Windows System Restore points, or manager state exports).
   - *Architectural Hook*: Pre-execution and post-execution **Lifecycle Hooks** on the `Executor` allow optional checkpoint plugins to run before any `RiskLevel::Destructive` plan executes.

7. **AI / Coding-Agent Integration (Structured JSON & MCP)**
   - *Prediction*: Local coding agents will want to inspect installed toolchains, diagnose shadowed binaries, or propose missing dev dependencies safely.
   - *Architectural Hook*: Every command supports deterministic `--json` output, and the read-only `Discovery` + `Plan` APIs can be exposed directly as a local MCP server while keeping mutating `Apply` actions gated behind human approval.

### Architectural Invariants to Protect Early
To ensure these future extensions remain additive rather than disruptive, the initial implementation should preserve five invariants:
1. **Never couple `rigmeld-core` to CLI I/O** (all prompts, tables, and spinners live in `rigmeld-cli`).
2. **Never execute subprocesses directly inside providers** (always go through the injectable `CommandRunner` trait).
3. **Keep `MachineSnapshot` and `ExecutionPlan` serializable and versioned** from v0.1.
4. **Separate canonical tool identity from provider-specific package coordinates** (never hardcode `winget` or `scoop` IDs as primary keys in core logic).
5. **Treat live machine discovery as the single source of truth**, never an internal state cache.
