# PeerTalk 0.5.0-beta.1

GitHub **pre-release** for testing. Stable and store distribution remain on hold.

This beta adds English and Russian resources, profile checks, safer attachment handling and staged Windows updates. It includes a fix for RUSTSEC-2026-0715. Windows is the primary test platform. Linux packages and the ARM64 test APK are experimental.

Exit PeerTalk completely and preserve your profile folder before upgrading. Export your identity separately. A backup does not include conversations. Compare checksums and use the detached signature verifier in a trusted installation. No Windows publisher certificate is included.

Known limitations include intermittent public discovery and relay failures, unconfirmed cross-platform connectivity in Russia, and unverified real voice and hardware behavior. The APK carries a test signature. See [results and blockers](../RELEASE_REPORT.md).
