---
id: TCD-0001
title: "Rigmeld Vision Description"
revision: 2
status: approved
---

| Revision | Date       | Summary           |
| -------- | ---------- | ----------------- |
| 0        | 2026-12-13 | Baseline Document     |
| 1        | 2026-12-13 | Named the tool Attune |
| 2        | 2026-12-13 | Renamed tool to Rigmeld (short CLI: `rigm`) |
<!-- zen:cols=124,149,311 -->

# Rigmeld Vision

## Vision Statement

Build **Rigmeld** (`rigm`), a cross-platform CLI tool that analyzes, provisions, and maintains consistent development environments across heterogeneous machines — such as a corporate Windows laptop, a personal Windows desktop, and a personal Arch Linux workstation — by orchestrating the native and ecosystem package managers already in use rather than replacing them.

## The Problem

Maintaining a consistent development environment across multiple machines is difficult in practice:

- **Brownfield reality:** Machines rarely start from a clean slate. Corporate devices arrive with preinstalled software, security policies, and IT-managed tools that cannot be wiped or replaced. Personal machines accumulate ad-hoc installs over time.
- **Limits of hermetic tools:** Deterministic, all-in-one systems like Nix work well when you have full control over a machine, but they clash with environments where you must coexist with preinstalled tools, Windows-native ecosystems, or partial administrative control.
- **Fragmented toolchain management:** Modern development relies on a mix of specialized managers—`scoop`, `winget`, `choco`, `mise`, `uv`, `npm`, `bun`, system package managers (such as `pacman`), and others. Keeping track of *what* is installed, *where* it came from, and *how* it should be updated across OSes and machine roles quickly leads to configuration drift.
- **All-or-nothing friction:** Many provisioning scripts assume a fresh install and run linearly, making it hard to selectively update one area of a setup or change how a single tool is managed without risking unrelated parts of the environment.

## Core Capabilities

### 1. Machine Analysis & State Discovery
Inspect any machine before making changes to build an accurate picture of its current state:
- Detect installed tools, runtimes, dev dependencies, and applications.
- Identify **how** each item is currently managed (e.g., via `scoop`, `winget`, `choco`, `mise`, `uv`, `npm`, `bun`, system package manager, manual installation, or preinstalled/unmanaged).
- Compare actual machine state against the desired configuration to surface drift, conflicts, duplicates, and unmanaged items.

### 2. Declarative Provisioning (Fresh Setup)
Bootstrap a new or freshly installed machine from a single, portable configuration:
- Express desired tools, runtimes, and applications in a unified config.
- Support machine profiles and platform-aware mappings so a shared baseline can adapt cleanly across contexts (e.g., *Work Windows*, *Private Windows*, *Private Arch Linux*).
- Delegate installation to the configured underlying managers rather than reinventing package distribution.

### 3. Selective & Incremental Updates
Apply changes with fine-grained control rather than forcing full-machine runs:
- Target specific areas (e.g., Python toolchain, Node/JS runtimes, CLI utilities), specific managers, or individual tools.
- Preview planned actions before applying them so changes are predictable and safe on daily-driver machines.

### 4. Management Style Migration
Evolve how tools are managed over time without manual cleanup guesswork:
- Transition a specific tool from one management style to another (for example, moving a tool from a manual install or `choco` to `scoop` or `mise`).
- Explicitly adopt, pin, or ignore preinstalled/externally managed tools so the environment stays intentional even when full control isn't possible.

## Guiding Principles

- **Reality-First (Brownfield-Friendly):** Always observe and respect the existing state of a machine before proposing changes.
- **Orchestrator, Not Replacement:** Embrace and unify best-in-class managers (`scoop`, `choco`, `winget`, `mise`, `uv`, `npm`, `bun`, OS package managers) instead of trying to replace them.
- **Cross-Platform, Context-Aware:** Share intent across Windows and Linux, and across work and personal machines, while allowing per-OS and per-profile overrides.
- **Selective & Transparent:** Every operation should be inspectable, scoped to what the user asks for, and safe to run repeatedly.

## Non-Goals

- **Not a new package manager:** Rigmeld coordinates existing package and version managers; it does not host packages or replace their registries.
- **Not a hermetic/immutable OS builder:** It does not aim to replicate Nix-style bit-for-bit system isolation where full machine ownership is required.
- **Not an MDM or corporate IT replacement:** It coexists with enterprise-managed software rather than trying to override or bypass organizational controls.



