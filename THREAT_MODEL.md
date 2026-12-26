# PeerTalk threat model · 0.5.0-beta.1

Assets include the identity secret, device key material, messages, attachments, audio, screen frames, relationships and update trust. A trusted local OS, correctly installed client, uncompromised build environment and the user's verification of the peer are assumptions. In a group, each recipient is an endpoint.

| Boundary or actor | Controls in this build | Remaining exposure |
| --- | --- | --- |
| Unknown sender or impersonator | Random identity per new profile, full public-key ID, checksum for transcription, authenticated peer checks, consent and blocking. Verify fingerprints independently. | Names and photos can be copied. First contact through an untrusted channel can introduce the wrong person. |
| Malicious relay, discovery service or network observer | Iroh QUIC and authenticated TLS for the separate TCP message path. Data streams and media are encrypted between connected endpoints. Signed, expiring invitations. | Discovery records, addresses, relay selection, timing, sizes and availability are exposed to varying degrees. Services can withhold routes. No anonymity or guaranteed delivery. |
| Repeated requests or reordered data | Persistent operation IDs, revisions, acknowledgements, message IDs, tombstones and bounded retry. Group membership and revisions checked. | No distributed transaction. A group member can retain received data. Losing local history or restoring old state can affect replay behavior. |
| Untrusted attachments and frames | Size, shape and name checks, private opaque storage tokens, authenticated chunks, timeouts, preview limits, explicit save and warning for risky extensions. | A valid file can still be harmful. Media and image libraries include native code. File extension checks cannot establish safety. |
| Spam and resource pressure | Limited pending inbox, rate gate for new requests, bounded connections, queues, group size and disk reservations. | The rate window resets at process exit. Shared limits can delay legitimate senders. Free space can change externally. |
| Local user or stolen device | DPAPI on Windows, Secret Service on Linux, Android Keystore and encrypted application payloads. Password-protected exports. | Database structure, identifiers, timestamps, logs, filenames on export, notifications and clipboard can reveal information. Same-user malware and an unlocked compromised device are outside the protection boundary. |
| Screen and microphone | Explicit call, source selection, preview and stop controls. OS permissions where required. | A recipient can record a session. Windows loopback can include calls and alerts from other apps. |
| Compromised update or dependency | Lockfile, vendored source, pinned binary digests, manual signed verification, read-only CI and dependency checks. | Initial trust, stolen signing keys, compromised builders, unpublished defects and unreviewed transitive/native code remain risks. |

There is no group-wide forward-secrecy claim, remote deletion guarantee, independent protocol certification or assurance against traffic analysis. See [controls and evidence](SECURITY_AUDIT.md).
