# Roadmap

## Milestone 0 — Foundation (In Development)
- [x] Public repository and Cargo workspace layout
- [x] Shared core contracts, configuration and logging
- [x] Native GUI shell and initial system inventory
- [x] CI and Windows x64 release workflow
- [ ] Validate Windows build and commit generated Cargo.lock
- [ ] Add GPU inventory through a documented Windows provider
- [ ] Persist preferences and implement light/dark themes

## Milestone 1 — Read-only diagnostics
- [ ] Service and startup inventory
- [ ] Power-plan inspection
- [ ] Hardware and OS compatibility report
- [ ] Privacy-reviewed diagnostic export

## Milestone 2 — Reversible optimisation
- [ ] Action catalogue with evidence, risk and privilege metadata
- [ ] Capture original values and verify rollback before applying
- [ ] Balanced and Performance recommendations
- [ ] Extreme profile with explicit warning and confirmation
- [ ] Never disable Defender, Firewall or Windows Update by default

## Milestone 3 — Benchmarking
- [ ] CPU, RAM and disk measurements
- [ ] Boot-time measurement with documented source
- [ ] FPS and frametime where a supported source exists
- [ ] 1% and 0.1% lows only when genuinely measured
- [ ] Before/after reports with environment metadata

## Milestone 4 — ISO Builder
- [ ] Official ISO selection and provenance checks
- [ ] Integrity verification and safe workspace management
- [ ] DISM-based image servicing
- [ ] Output validation and build manifest
- [ ] No redistribution of proprietary Windows files
