<img src="ui/logo.svg" width="88" alt="PeerTalk">

# PeerTalk 0.5.0-beta.6

[Windows ↔ Debian · First contact](FIRST_CONTACT_INVESTIGATION.md)

Local test candidate. [Engineering review](FULL_AUDIT.md) · [Open issues](KNOWN_ISSUES.md). Public ID discovery is still unreliable.

[Русский](README.ru.md) · [Releases](https://github.com/Bandanuel/PeerTalk/releases) · [Build](BUILD-0.5.md) · [Friend request tests](FRIENDS_REPORT.md) · [Security](SECURITY.md) · [Privacy](PRIVACY.md)

PeerTalk is a lightweight native messenger for small groups of friends. Create a local profile, share an ID and approve a contact request. No phone number, central account or personal server is required. Both clients need to be running for delivery.

**Test build.** Windows Beta, experimental Linux and Android. Public lookup and relay access have been intermittent. Cross-platform connectivity in Russia without a VPN remains unverified. [First-contact test report](ROUTING_AUDIT.md).

![A conversation in PeerTalk](release-materials/screenshots/windows/en/chat.png)

## What works in the Windows test build

- Direct chats, search, replies, editing, read receipts and a local retry queue. Desktop attachments up to 32 MiB, voice notes and image previews.
- Private groups and voice calls for up to eight people including you. Each pair of participants should approve one another. Group traffic and upload grow with the group.
- Microphone and output selection, push to talk, gain, noise and echo controls. Experimental one-to-one camera and screen sharing. One screen presenter at a time.
- English and Russian, separate local profiles and password-protected identity export. Choose ID only for the key, name and avatar. Desktop Full backup also transfers settings, contacts, groups, saved history, queued messages and files. Restore your own archives only. Close the original client first.

| Platform | Install and requirements |
| --- | --- |
| Windows x64 · Beta | Windows 10/11 target. Run `PeerTalk-Setup.exe` for a per-user installation, or put `PeerTalk.exe` alone in a writable folder. Installer and portable profiles have separate locations. Windows 10 requires separate testing. |
| Linux x86_64 · Experimental | glibc 2.35+, ALSA, X11 or Wayland, fontconfig, libxkbcommon, unlocked Secret Service with `secret-tool`, Zenity or KDialog. Install with `sudo apt install ./peertalk_0.5.0.beta.6_amd64.deb` or run `chmod +x PeerTalk-x86_64.AppImage` and `./PeerTalk-x86_64.AppImage`. Additional portal and multimedia packages are listed in [Build](BUILD-0.5.md). |
| Android ARM64 · Experimental | Android 9+ (API 28). For isolated tests only, use the test-signed APK on a spare device. Check the signing identity before an upgrade. Do not uninstall to bypass a signature mismatch. Mobile controls and media support differ from desktop. |

Check origin and [signatures](SECURITY.md) before opening any package. Exit the tray app before upgrading. Preserve the entire profile folder and export an encrypted identity backup first. The installer leaves profile data on disk when removed.

## First conversation

1. Open **App → My profile** and set your name. The first launch uses Russian on Russian systems and English elsewhere. Change it under **Settings → English / Русский** and fully quit and reopen on desktop.
2. Open **My ID** and copy the friend link or show the QR code. Your friend can use an external scanner and paste its text into **Add a friend**. A 16-character code also works on the same local network with mDNS enabled. Full IDs and older PTI2 invitations still work. Verify the full ID over a trusted channel before accepting.
3. Wait for delivery, accept the request and message each other. If lookup fails, try **My ID → Full ID and network invitation**. Share this one-hour invitation privately as it may contain IP addresses. Compare UTC events under **Network** on both clients.
4. In **App → Voice and video** choose devices and test with headphones. Select an online contact or group, press **Call** and have others answer. Both sides must hear speech. The TCP/TLS fallback carries chat only.
5. During a call choose **Screen**, select a window or monitor, inspect the preview, then choose **Share**. Hide sensitive content first. Optional Windows audio includes the entire playback mix. Use **Stop** to end sharing separately.

![Group voice call](release-materials/screenshots/windows/en/group-call.png)

[All nine Windows views](release-materials/screenshots/windows/en/) use demo profiles and synthetic audio. They were captured in an instrumented release build. No Linux or Android screenshots have been substituted.

## Architecture and limits

Rust and Slint on desktop, Java and Rust on Android. Iroh negotiates authenticated QUIC connections using protocol 4 with fallback to 3 or 2. TCP/TLS supports 3 and 2. Local mDNS, public discovery, DHT and relays can help find peers. A reachable authenticated TCP/TLS route can keep messages moving. Direct-only disables relays. Publishing a public IP to the DHT in that mode requires a separate opt-in. Custom Pkarr profiles can opt in to the default DNS and Pkarr services alongside the custom service. DHT is independent. Local-only limits discovery and routing. Strict NAT and unavailable services can prevent a connection.

Local storage uses SQLite with encrypted payloads and separate protected keys. Peer addresses, timing, identifiers and other metadata have different exposure from message contents. Read the [threat model](THREAT_MODEL.md) before sharing sensitive information. No cloud mailbox or multi-device synchronization.

## Build and test

Use Rust 1.100.1, the native toolchain and Python 3.11+. Install [platform prerequisites](BUILD-0.5.md), then run `python -X utf8 qa/localize.py --check` and `cargo build --locked --release --bin peertalk` on desktop. Run `cargo test --locked --release --bin peertalk` with a disposable test session. See the [routing audit and first-contact measurements](ROUTING_AUDIT.md), [device checks](REAL_DEVICE_TESTS.md), [changes](CHANGELOG.md) and [internal review](SECURITY_AUDIT.md).

GPL-3.0-only. See [LICENSE](LICENSE) and [third-party notices](THIRD_PARTY_NOTICES.md).
