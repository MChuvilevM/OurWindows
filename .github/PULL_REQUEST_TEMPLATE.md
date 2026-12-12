## Summary

Describe what changed and why.

## Validation
- [ ] cargo fmt --all -- --check
- [ ] cargo check --workspace
- [ ] cargo clippy --workspace --all-targets -- -D warnings
- [ ] cargo test --workspace

## Safety review
- [ ] No hidden system changes or privilege escalation
- [ ] Any mutation captures original values and has tested rollback
- [ ] No security controls disabled by default
- [ ] No telemetry or personal data collection without consent

## Documentation
- [ ] README, docs and roadmap updated
- [ ] GUI screenshots included where relevant
