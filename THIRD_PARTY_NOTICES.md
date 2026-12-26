# Third-party components

PeerTalk remains [GPL-3.0-only](LICENSE). Retain upstream author credits and applicable license texts when redistributing. The [collected notices](THIRD-PARTY.txt) cover Cargo metadata across all targets, including build tools. They also include the native codec notices. Inclusion in the list does not mean the component is linked into every binary.

| Component | Origin and licensing |
| --- | --- |
| Rust crates | Cargo.lock plus `packaging/inventory.py` produce a dependency graph, declared license expressions, available checksums and collected notices. The distribution includes PeerTalk.cdx.json. Review alternative licenses and exceptions against the actual target. |
| Slint | This project uses the GPL-compatible option for the open source application. Retain source and notices, see [Slint licensing](https://slint.dev/faqs). |
| libp2p-tls 0.6.2 | MIT, copyright Parity Technologies (UK) Ltd. and Protocol Labs. [Vendoring notes](vendor/libp2p-tls/README.md) and [terms](vendor/libp2p-tls/src/lib.rs). |
| libopus 1.6.1 and SpeexDSP 1.2.1 | Vendored C sources. Retain [Opus terms](vendor/opus/COPYING) and [SpeexDSP terms](vendor/speexdsp/COPYING) including Xiph.Org and contributor credits. |
| Android support | [Kotlin stdlib 2.0.21](https://kotlinlang.org/docs/faq.html) under Apache 2.0 and [rustls-platform-verifier Android 0.2.0](https://github.com/rustls/rustls-platform-verifier) under Apache 2.0 or MIT. Download hashes pinned in packaging/android.py. |
| AppImage | [Type 2 runtime](https://github.com/AppImage/type2-runtime), asset 657374641, digest pinned in packaging/linux.py. Preserve runtime source and its component notices for the exact release. |
| Windows packaging | NSIS 3.11 and bundled installer plug-ins. Verify attribution requirements against the exact distribution and SDK redistributables before mirroring. |
| Assets | The release uses the existing PeerTalk logo, SVG controls, installer icon and test screenshots. System fonts are requested by name. No new third-party marks or font files were added. The audio fixtures used for local testing are excluded. |

The automated allowlist checks declared Cargo licenses. A final review of native and installer components, runtime correspondence, historical artwork provenance, embedded fonts and target-specific notices is still required. The inventory cannot establish all redistribution rights. Supply complete corresponding source and build instructions with any future public binary release.

Invitation QR codes use [qrcodegen 1.8.0](https://docs.rs/qrcodegen/1.8.0/qrcodegen/) from Project Nayuki. The MIT notice is included in THIRD-PARTY.txt.
