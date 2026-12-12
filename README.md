# OurWindows

A transparent, reversible Windows toolkit built with Rust.

OurWindows is an open-source project for inspecting Windows systems, applying carefully reviewed configuration changes, servicing official user-provided installation media, and measuring real performance.

> **Status: foundation in development.** This first milestone is an inspect-only desktop application. System optimisation, ISO authoring, benchmark collection and rollback execution are not implemented. Do not treat this repository as a production debloater.

## Principles
- No silent system changes or hidden elevation.
- Defender, Firewall and Windows Update are not disabled by default.
- Every future mutation must capture its previous state and have a verified rollback plan.
- Unavailable metrics are shown as unavailable; benchmark results are never fabricated.
- No telemetry by default.
- ISO workflows use official media supplied by the user. No Windows images or proprietary system files are distributed.

## Current status
| Area | Status |
| --- | --- |
| Cargo workspace and shared core | In Development |
| Native desktop shell | In Development |
| CPU, memory, OS and disk inventory | In Development |
| GPU inventory | Planned |
| Performance Engine | Planned |
| ISO Builder | Planned |
| Benchmark Engine | Planned |
| Recovery System | Planned |

## Architecture
- ourwindows-app: desktop GUI and system overview.
- ourwindows-core: configuration, logging, errors and module contracts.
- performance-engine: future read-only analysis and approved optimisation actions.
- iso-builder: future DISM servicing of official user-provided Windows media.
- benchmark-engine: future genuine measurements and comparisons.
- recovery-system: future change journal and rollback.

See docs/ARCHITECTURE.md, docs/ROADMAP.md, docs/CONTRIBUTING.md and SECURITY.md.

## Technology
The GUI uses egui/eframe, a native Rust UI stack with a compact application model. System inventory uses sysinfo for supported CPU, memory, OS and disk data. Windows-specific functionality will be isolated behind narrow interfaces and documented APIs.

Dependencies are centralised in the workspace manifest. CI resolves the dependency graph and uses the generated lockfile for locked validation. The first validated Windows dependency resolution will be used to commit Cargo.lock.

## Build
Requirements: Rust stable (MSRV target 1.95), Cargo and Windows 11 x64.

Clone this repository, then run cargo check --workspace, cargo test --workspace and cargo run -p ourwindows-app.

The release workflow builds a portable Windows x64 executable. End users will not need Rust or Cargo to run a published binary.

## Safety
This project is experimental. System tuning can affect security, reliability, compatibility and updateability. Future risky operations will require explicit consent, a clear explanation and a verified rollback path. Keep independent backups. OurWindows does not distribute Windows ISOs and does not replace a valid Microsoft licence.

## Contributing
Read docs/CONTRIBUTING.md and CODE_OF_CONDUCT.md. Report vulnerabilities privately as described in SECURITY.md.

## Licence
GNU General Public License v3.0 or later. See LICENSE.
