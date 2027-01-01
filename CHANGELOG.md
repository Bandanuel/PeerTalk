# Changes

## 0.5.0-beta.7

- Retry a late publication while other address lookups are still running.
- Try remaining TCP routes as slots open and restore TCP after a dropped session during a QUIC upgrade.
- Deduplicate TCP endpoints in signed invitations and detect Android network recovery without an IP change.
- Public ID discovery is still unreliable. See [measurements and limitations](CONNECTIVITY_FOLLOWUP.md).

## 0.5.0-beta.6

- Protect existing attachments when a profile database is missing or incomplete.
- Accept newly signed TCP candidates during a pending dial and recheck delayed discovery records.
- Improve Android network transitions, sharing shutdown and audio playback after pauses.
- Update Linux D-Bus dependencies. Public-ID discovery remains unreliable. See COMPREHENSIVE_REVIEW.md.

## 0.5.0-beta.5

- Register DHT before the first lookup and feed route updates to pending connections.
- Show network invitation readiness on desktop and Android.
- Add [Windows and Debian measurements](FIRST_CONTACT_INVESTIGATION.md). Public ID discovery remains unreliable.

## 0.5.0-beta.4 · local test candidate

- Pace full message queues and distinguish incomplete group delivery from an acknowledgement.
- Recheck discovery independently, filter synthetic TCP addresses, keep TLS progressing during QUIC negotiation and coalesce Android network changes.
- Page desktop history, skip redundant migration writes, add encrypted desktop profile transfer with saved chats and files.
- Stop blocked Windows capture helpers. Preserve queued audio on duplicate packets and show arrival jitter.
- [Test results and release blockers](FULL_AUDIT.md). Public ID reachability and physical cross-platform testing remain open.

## 0.5.0-beta.3 · test build

- Separate diagnostics for DNS, Pkarr, DHT, relay selection, transport and contact receipt. Retry failed negotiation over the other available transport.
- Public IP publication in direct-only mode requires explicit consent. Custom Pkarr can optionally use the default services as well.
- Public ID lookup remains unreliable. See [first-contact tests](ROUTING_AUDIT.md) before deployment.

## 0.5.0-beta.2 · test build

- Friend links, QR codes, local mDNS codes and optional signed network invitations with one-hour route hints. Legacy full IDs and PTI2 remain valid.
- QUIC 4 and TCP/TLS 3 keep the authenticated request channel available for a decision. Clients can still negotiate the older exchange. Priority dialing, targeted retries, bounded cancellation records and redacted diagnostics.
- Windows, Linux and Android share contact state and delivery receipts. See the [test report](FRIENDS_REPORT.md) for timing, limitations and outstanding device checks.

## 0.5.0-beta.1 · GitHub pre-release

- English and Russian desktop and Android resources, locale detection, persisted selection and bilingual Windows setup. New demonstration screenshots.
- Profile integrity checks and identity regression coverage. New-request rate limit, idempotent retries, and fewer redundant connection attempts while TCP chat is active.
- Concurrent disk reservations, safer portable filenames, exact encrypted attachment length checks and explicit export warnings. Reuse chunk buffers and bound avatar caching.
- Semantic version checks for signed updates. Stage Windows replacement before changing the installed executable. Android version code 500. Debian version 0.5.0~beta.1.
- Upgrade serde_bencode to 0.2.5. Add dependency policy, SBOM generation, pinned workflow actions, distribution hashes, security documentation and device test plan.

Protocol versions remain QUIC 3/2 and TCP/TLS 2. No destructive database migration. Public discovery and relay operation remain inconsistent. Windows Beta, Linux and Android Experimental. Published for testing only.

## 0.4.1

Local baseline for profile recovery, route retries, TCP-only chat state and cross-platform diagnostics. [Earlier verification plan](qa/VERIFY-0.4.1.md).
