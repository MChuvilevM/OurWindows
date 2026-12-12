# Architecture

## Workspace boundaries
| Crate | Responsibility | Status |
| --- | --- | --- |
| ourwindows-app | GUI and system overview | In Development |
| ourwindows-core | Configuration, errors, logging and contracts | In Development |
| performance-engine | Analysis and reviewed optimisation | Planned |
| iso-builder | Official media validation and DISM | Planned |
| benchmark-engine | Genuine measurements | Planned |
| recovery-system | Change journal and rollback | Planned |

## GUI
The application uses egui/eframe. Immediate-mode rendering keeps UI state explicit and avoids a separate web runtime. Domain crates do not depend on UI code.

## System inventory
sysinfo is used for supported CPU, memory, OS and disk information. GPU discovery is not implemented in this milestone and is labelled unavailable rather than guessed. Future Windows-specific providers must handle OS versions explicitly.

## Safety boundary
Before a mutation can execute, its API must include an operation identifier, explanation, risk and privilege metadata, precondition checks, captured original values, a rollback plan validated before applying, explicit user approval, structured audit logging and postcondition verification.

Security controls remain enabled by default. No module may silently elevate or execute arbitrary shell input.

## Errors and logging
Shared errors live in ourwindows-core. Tracing provides diagnostics; logs must not contain secrets or unnecessary personal data. Configuration defaults disable telemetry.
