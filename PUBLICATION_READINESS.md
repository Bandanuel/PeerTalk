# Publication readiness · GitHub pre-release only · 26 December 2026

PeerTalk 0.5.0-beta.1 is authorized for a public GitHub pre-release. Stable and third-party distribution remain on hold. No marketplace account, listing, email or review request has been made. No approval is implied. The earlier Uptodown reasons below were reported by the owner. They are not universal store rules.

| Uptodown feedback | Response and evidence | Remaining gate |
| --- | --- | --- |
| Preliminary version | Windows installer update, locked-file failure and uninstall tested. [Report](RELEASE_REPORT.md) and [device plan](REAL_DEVICE_TESTS.md). | Still Beta. Public search was intermittent, forced relay failed, human calls and real network matrix open. Do not rename as Stable. |
| English unavailable | [Catalog](locales/messages.tsv) and [UI checks](qa/locale_ui.py) cover English and Russian. First-run locale, switch and persistence tested in desktop QA. | Native Windows 10 and other device accessibility review, Android and Linux runtime validation. |
| Insufficient security evidence | [Internal findings](SECURITY_AUDIT.md), [threats](THREAT_MODEL.md), [notices](THIRD_PARTY_NOTICES.md), [reporting](SECURITY.md), [privacy](PRIVACY.md), checksums and SBOM. RustSec advisory fixed. | No independent certification, local antivirus verdict or trusted Windows publisher signature. Review remaining third-party obligations and security contact. |
| Obsolete screenshots | [English](release-materials/screenshots/windows/en/) and [Russian](release-materials/screenshots/windows/ru/) captures from the actual instrumented Windows client. | Recapture on the exact final public executable if required. Linux and Android need their own screenshots. |

[English reconsideration draft](release-materials/UPTODOWN.md) · [Bilingual product materials](release-materials/README.md) · [Draft release notes](release-materials/RELEASE_NOTES.md)

## Channels checked

The following is a preparation record. Recheck current requirements at submission time.

| Channel | Source and specific preparation |
| --- | --- |
| GitHub Releases | [GitHub release controls](https://docs.github.com/en/repositories/releasing-projects-on-github/managing-releases-in-a-repository). Use the reviewed commit, tag v0.5.0-beta.1, pre-release flag and matching source, signatures, hashes, inventory and notes. No release workflow runs on push. |
| Uptodown | [Developer guide](https://support.uptodown.com/hc/en-us/articles/4424141383181-Basic-guide-to-register-and-publish-apps-on-Uptodown) and [criteria](https://support.uptodown.com/hc/en-us/articles/360052792972-Uptodown-s-app-publication-criteria). Keep the Windows submission separate, use the English media set and optional localized images. Hold reconsideration until the original gates close. |
| AlternativeTo | [FAQ](https://alternativeto.net/faq/). Requires a verified submitting account and editorial review. Prepare project URL, accurate open-source classification, messaging features, working platform links and screenshots. Check for an existing listing before creating one. |
| Softpedia | [Official site](https://www.softpedia.com/). A current authoritative developer submission procedure could not be confirmed. No platform-specific application prepared. Hold and confirm directly before sending any file. |
| MajorGeeks | [Staff submission discussion](https://forums.majorgeeks.com/threads/can-i-submit-an-app.326463/) and [submission guidance](https://forums.majorgeeks.com/threads/how-can-i-submit-software-to-majorgeeks.198114/). Human review and manual contact. Confirm the current recipient and eligibility before an owner-authorized message. No automated submission. |
| SourceForge | [Project creation and GitHub import](https://sourceforge.net/p/add_project). Owner must decide whether to operate a separate project or mirror. Preserve licensing, release verification, canonical source and version provenance. |
| F-Droid | [Inclusion policy](https://f-droid.org/docs/Inclusion_Policy/) and [submission guide](https://f-droid.org/en/docs/Submitting_to_F-Droid_Quick_Start_Guide/). Requires reviewable free source and build metadata. Prepare a source-build recipe for Cargo/NDK, verifier AAR and Kotlin inputs, review networking anti-features and document signing. Current test APK alone is insufficient. |
| Flathub | [Requirements](https://docs.flathub.org/docs/for-app-authors/requirements), [AppStream](https://docs.flathub.org/docs/for-app-authors/metainfo-guidelines) and [submission](https://docs.flathub.org/docs/for-app-authors/submission). Needs a validated application ID, Flatpak manifest, corresponding metainfo, native screenshots and permission review. Verify keyring and portals. DEB/AppImage do not constitute a Flatpak submission. |
| Microsoft Store | [EXE/MSI requirements](https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msi/app-package-requirements). Current unpackaged path needs trusted code signing of all PE files, versioned package URL and reliable silent installation. Confirm Partner Center account and certification data. Detached PeerTalk signatures do not meet that signing requirement. |

For all channels, confirm ownership, technical support and privacy contacts, applicable redistribution rights, final device evidence and exact signed artifact hashes. Keep Android test builds out of production listings.
