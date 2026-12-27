# Reporting and verifying security issues

This development tree targets 0.5.0-beta.4. The [internal security review](SECURITY_AUDIT.md) covers beta.4 and preserves the earlier beta.1 findings. Older releases may lack dependency and transfer fixes. There is no supported Stable branch or guaranteed response time yet.

Check the [repository security page](https://github.com/Bandanuel/PeerTalk/security). If available, use **Report a vulnerability** as described in [GitHub's instructions](https://docs.github.com/en/code-security/how-tos/report-and-fix-vulnerabilities/report-privately). Otherwise open an issue asking for a private channel without posting technical details. A dedicated private reporting address and response rota remain pending owner confirmation.

Include version, platform, expected and actual behavior, impact and a minimal reproduction with disposable profiles. Review diagnostics first. Remove contact identifiers, addresses, invitations, messages, credentials, profile data, crash dumps and keys. Never send a backup.

## Manual updates

Get files from the [official project](https://github.com/Bandanuel/PeerTalk/releases). PeerTalk does not automatically download or execute an update. Use a previously trusted build and put the matching `.sig` beside the original unchanged filename. Open **App → About → Verify update file**. A successful check authenticates the signed version, name and BLAKE3 digest using the pinned public release key. A plain checksum downloaded with a package only checks consistency. Establish trust in the first install separately. Do not launch an unexpected, unsigned or modified update.

The verifier compares semantic versions, rejects downgrades and prevents a stable client switching to a prerelease. It has no remote revocation list or forced minimum patch level. It cannot prevent someone manually replacing files, installing an older installer outside the app or changing a file after verification. The signature is separate from Windows Authenticode and Android package signing. The included APK uses a test identity.

Before upgrading, export an encrypted identity backup, quit completely and copy the closed profile folder to safe storage. Keep the original account and key store available. If replacement fails, preserve the old folder and original database. Restore a matched copy into an isolated profile. Never point another instance at the open database or overwrite an existing identity. History is not in a `.ptbackup`.

[Internal review](SECURITY_AUDIT.md) · [Threat model](THREAT_MODEL.md) · [Privacy](PRIVACY.md)
