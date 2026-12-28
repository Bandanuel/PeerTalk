# PeerTalk privacy notice · 0.5.0-beta.5

[Русский](PRIVACY.ru.md) · [Security contact](SECURITY.md)

PeerTalk creates a local identity without account registration. The client stores a protected key, settings, contacts, group state, local message history, transfer data and an outgoing queue. SQLite stores encrypted application payloads alongside readable indexes and metadata such as peer references, times and delivery state. Keys depend on the current OS account or device key store.

- Installed Windows uses `%LOCALAPPDATA%\PeerTalkData`. Portable Windows uses `PeerTalkData` beside the executable. A profile override can change this. Linux uses `$XDG_DATA_HOME/peertalk` or `~/.local/share/peertalk`. Android uses private app storage excluded from standard backup.
- Recipients get your ID, chosen name, avatar and the content you send. Connected clients may exchange presence, typing, delivery and read information. Direct peers can learn your IP address. A signed invitation contains network addresses and ports. Treat it as private, even after its one-hour validity.
- By default, local discovery, public discovery, DHT and relay assistance may operate. Local discovery announces identity on the LAN. A resolver, bootstrap service, relay or network operator may observe IP addresses, peer lookups, timing and traffic volumes. Relay infrastructure can see encrypted traffic. Direct-only disables relay use. In that mode, publication of a public IP together with the ID to the DHT requires explicit permission, off by default even on existing profiles. Disabling publication cannot recall cached records. Normal mode submits relay hints only. Selecting public lookup alongside a custom Pkarr endpoint shares queries and relay hints with the default services. The DHT has its own switch. A manual check can look up both the local and remote ID on the enabled services. Local-only is separate. PeerTalk does not control third-party retention.
- No built-in analytics, advertising SDK or automatic crash/diagnostic upload was identified in this review. A local diagnostic log records operational states. Network diagnostics include UTC events and shortened labels. Review before copying and redact any identifiers before sharing. Clipboard history and OS notifications may retain data.
- Microphone, camera, screen and optional system audio can expose sensitive material. On Android, network access and connection state support communication, audio and Bluetooth permissions support calls and routing, notifications and foreground services support ongoing calls or sharing. Screen capture uses system consent. Files and backups use the system picker. Permissions depend on OS and features.
- History is enabled initially. Disabling it still permits a delivery queue. Clear a chat or remove a profile folder only after saving needed data and quitting. Uninstalling Windows leaves profile data. Removing Android app data can permanently remove keys. Deletion cannot erase recipients' copies, other backups, exports, screenshots or external logs.
- Export contains the identity secret, name and avatar. Protect the export with a unique password, stored separately. There is no central password recovery. Transfer one identity between devices with the previous copy offline.

This notice describes the reviewed client. Operator contact details, jurisdiction-specific obligations and publication disclosures need owner review before distribution.

## Sharing contacts

The friend link and QR contain a public key and checksum. The stable nearby code can link sightings of the same device. The lookup matches locally without submitting the code to a server. A network invitation adds addresses and can identify a built-in relay. Its one-hour expiry does not erase copies. QR readers and clipboard sync may keep copies. Android uses the Wi-Fi multicast permission when adding a friend or displaying your own ID.

To handle cancellation before delivery the profile keeps up to 256 local sender tags and encrypted operation revisions. Diagnostic exports contain the version, platform, counters and UTC timestamps. Keys, IDs, IP addresses, message text and invitations are excluded.

Desktop PTBK02 archives contain the same identity, settings, contacts, groups, saved history, queued messages and files. The snapshot can expose SQLite metadata on local temporary storage. File lengths and the archive version remain visible. Use a unique password and a trusted destination. Never send the archive with diagnostics. PTBK01 contains the identity, name and avatar only.
