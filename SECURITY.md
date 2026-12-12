# Security Policy

## Supported versions
Security reports are accepted for the latest code on the default branch. There are no stable releases yet.

## Reporting
Please do not publish exploitable details in a public issue. Use GitHub's private vulnerability reporting feature for this repository, if available, or contact the maintainer through the GitHub profile.

Include affected commit/version, impact, reproduction steps and suggested mitigation. Do not include personal data or secrets.

## Security design
- No telemetry by default.
- No silent system changes or hidden privilege elevation.
- Defender, Firewall and Windows Update remain enabled by default.
- Future mutations must capture original values and verify rollback before execution.
- User-provided Windows media only; no redistribution of proprietary images.
