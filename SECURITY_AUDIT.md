# Internal security review · 0.5.0-beta.1

26 December 2026. Developer review, dependency tools and local regression tests. No third-party certification, penetration test or guarantee of absence of defects. [Threat assumptions](THREAT_MODEL.md) and [release evidence](RELEASE_REPORT.md) are part of this assessment.

## Findings and disposition

| Priority | Finding and action | Evidence or open question |
| --- | --- | --- |
| P0 · fixed dependency | RustSec flagged stack exhaustion in deeply nested bencode decoded by `serde_bencode` 0.2.4, pulled in by n0-mainline for DHT. Updated only that registry package to 0.2.5. | [RUSTSEC-2026-0715](https://rustsec.org/advisories/RUSTSEC-2026-0715.html). Lockfile checksum checked. No claim of demonstrated exploitation in PeerTalk. |
| P0 · Stable and store hold | No trusted Windows publisher certificate or production Android signing identity supplied. Public relay unreliable. | Local detached signatures are separate from OS signing. Full network and real-device gates remain open. |
| P1 · mitigated | Parallel transfers could each assume all free space was available. Added in-flight accounting, disk margin, quota checks, bounded chunks and receive timeouts. | Reservation exhaustion and release tested. External processes can consume disk space. Interrupted transfers must still be tested with a real disk filling up. |
| P1 · mitigated | Inconsistent names across systems and incomplete attachment checks. Reject reserved names, direction overrides, hidden paths and separators, validate tokens and exact stored length, suggest .download for unknown or risky types. | Generated paste and filename cases, truncated and extra stored bytes. Explicit export creates a new file, synchronizes writes and removes partial output on error. No automatic open or malware classification. |
| P1 · mitigated | Empty or damaged DB could look like a new profile. Check existing DB, run SQLite quick_check and preserve the missing-key refusal. | 128 isolated IDs and reopens, empty and damaged headers, legacy profile and import tests. A quick check is not a backup. |
| P1 · mitigated | Contact floods and repeated delivery. Cap new incoming transitions at 12 per minute per process, retain 20 pending cap. Replays and existing operations avoid the new gate. | Burst/retry, reordered and crossed requests, block and lost acknowledgement tests. Distributed traffic can still deny service. |
| P1 · mitigated | Update version parsing could mishandle prereleases. Strict semantic comparison, signed name, version and content digest. Installer stages and replaces the EXE on the same volume. | Failed replacement of an open EXE preserved its previous hash. No all-files transaction, automatic rollback or revocation service. |
| P2 · open | Native codec, platform APIs, Android JNI, OS key stores and transitive dependency lifecycle. | Review and test on the target devices. Keep image and media limits. Recheck advice before each build. |

## Controls reviewed

- `vault.rs` uses OS randomness through getrandom, Iroh identity keys, a public-key ID with a short transcription checksum and separately comparable fingerprint. The checksum does not establish personal identity. Existing key material is loaded through platform storage. Backup password derivation uses Argon2id. Local record sealing uses XChaCha20-Poly1305 with fresh random 24-byte nonces and associated data. No new cryptographic primitive was introduced.
- `net.rs`, `tcp.rs`, `routes.rs` and `sync.rs` separate service reachability from peer authentication. QUIC and TCP/TLS must use the intended peer identity. Contact state is checked independently. Duplicate operations, revisions, message IDs and receipts have regression tests. Signed invitations have expiry. Users must still authenticate the first exchange of fingerprints.
- Network frame header limit 65,536 bytes, body text up to 8,192 bytes, fixed 64×64 RGB avatars, files up to 32 MiB. Incoming admission semaphores use 40 QUIC and 12 TCP slots. Group declarations validate membership, ownership and revisions. SQLite payload encryption excludes indexes and local metadata. See [privacy](PRIVACY.md).
- `room.rs`, `screen.rs`, `video.rs` and audio modules retain bounded membership, preview, capture and decode checks. Group members receive their own copy. Rust unsafe blocks and FFI remain around codecs, devices, screen and platform services. Review was selective. No exhaustive memory-safety analysis, long-running coverage-guided fuzzing, OS key-store certification or proof of protocol security was performed.

## Dependency and distribution evidence

Cargo audit 0.23.0 with the local RustSec database at `bc59f0e1a`. Original scan found one advisory. Final scan with yanked-package checking enabled returned **0 vulnerabilities, 7 unmaintained warnings**, no reported yanked entries. The snapshot has a finite coverage date.

| Crate | Warning |
| --- | --- |
| bincode 2.0.1 | RUSTSEC-2025-0141 |
| chrono 0.4.46 | RUSTSEC-2026-0543 |
| pin-utils 0.1.1 | RUSTSEC-2026-0441 |
| ttf-parser 0.25.1 | RUSTSEC-2026-0192 |
| zbus_names 4.3.5 | RUSTSEC-2026-0371 |
| zvariant 5.15.1 | RUSTSEC-2026-0370 |
| zvariant_derive 5.15.1 | RUSTSEC-2026-0372 |

Cargo deny 0.22.3 passed licenses, bans and sources under deny.toml and warned on 56 duplicate-version groups. Cargo tree was inspected for duplication and the DHT path. Multiple versions include base64 and bitflags. Avoid blind upgrades of protocol, time, font and platform stacks. Review upstream replacements and re-test serialization and compatibility separately. Unused features and every native dependency have not been exhaustively reviewed. Vendored libp2p-tls emits 11 compiler warnings. [Third-party notices](THIRD_PARTY_NOTICES.md) describes the all-target inventory and remaining licensing checks.

Microsoft Defender reported both antivirus and service disabled on the test host. No local Defender verdict was obtained. No security settings were changed. No binary was submitted to public scanners. Run a local scan with current definitions on a protected machine before release, review SmartScreen and signature status and preserve the result for each exact hash. Avoid uploading private projects or dumps. See [Microsoft's scanner reference](https://learn.microsoft.com/en-us/defender-endpoint/command-line-arguments-microsoft-defender-antivirus).
