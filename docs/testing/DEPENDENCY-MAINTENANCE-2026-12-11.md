# Cargo dependency maintenance, 2026-12-11

The follow-up to the PocketHLE static audit traces all five RustSec maintenance
notices to their callers. The scan used RustSec advisory-db commit
[`b6bd079`](https://github.com/RustSec/advisory-db/tree/b6bd079d7ce4e1ea314929f0f34728f9a4bef488).
The candidate lockfile has zero vulnerability advisories and three maintenance
notices in that database. The audit configuration still reports all notices.

| Notice | Caller and decision |
| --- | --- |
| [RUSTSEC-2025-0134](https://rustsec.org/advisories/RUSTSEC-2025-0134.html), `rustls-pemfile` | Removed by upgrading `rustls-native-certs` from 0.7.3 to 0.8.5. The desktop release checker still combines public roots and certificates successfully loaded from native or configured stores. A regression test covers both an unreadable source and a readable certificate alongside an unreadable source. The upstream loader now accepts path lists in `SSL_CERT_DIR` and reads regular files in these directories. |
| [RUSTSEC-2024-0384](https://rustsec.org/advisories/RUSTSEC-2024-0384.html), `instant` | Removed by upgrading the optional CLI display dependency `minifb` from 0.27.0 to 0.29.1, which uses `web-time`. The CLI requests software presentation on Wayland. Its display and input polling intervals are unchanged. |
| [RUSTSEC-2025-0141](https://rustsec.org/advisories/RUSTSEC-2025-0141.html), `bincode` | Kept while the native and managed checkpoint formats depend on bincode 1.3.3. The [shared codec](../../crates/pocket-snapshot/src/lib.rs) uses fixed-width little-endian data and decoder budgets derived from the declared size of each document or record. A new test checks byte-for-byte encoding and decoding against a fixed reference for the shared codec. |
| [RUSTSEC-2026-0192](https://rustsec.org/advisories/RUSTSEC-2026-0192.html), `ttf-parser` | Kept in both the [guest font path](../../crates/pocket-kernel/src/text.rs) and the desktop `epaint → ab_glyph → owned_ttf_parser` path. The epaint 0.34 release switched to Skrifa and requires Rust 1.92. PocketHLE's workspace and CI currently use Rust 1.90. |
| [RUSTSEC-2024-0436](https://rustsec.org/advisories/RUSTSEC-2024-0436.html), `paste` | Kept as a build-time macro dependency of `texture2ddecoder` for [PVRTC textures](../../crates/pocket-gles/src/texture.rs) and of `metal` for the Apple branch of the locked `wgpu-hal`. The current `texture2ddecoder` and `metal` releases in the registry still depend on `paste`. Newer `wgpu-hal` uses `objc2-metal` on Apple. |

## Compatibility gates for the remaining notices

1. **Checkpoint codec.** Compare a maintained candidate with the existing
   codec on fixed native and managed fixture archives from released builds.
   Verify reads of old snapshots and byte equality of the uncompressed
   payload if retaining their format versions. Exercise per-record byte
   budgets, malformed lengths, trailing data and cold restore through the
   [snapshot pipeline](../SNAPSHOTS.md). The [bincode-next 3.1.1 configuration](https://docs.rs/crate/bincode-next/3.1.1/source/src/config.rs)
   accepts a compile-time limit, while PocketHLE derives its decoder limit
   from each archive record at runtime. Prove equivalent decoder and
   allocation limits before migration. Any format change needs a separate
   reader for the previous format and new version identifiers.
2. **Fonts.** Evaluate Skrifa in the GDI path against representative TTF and
   TTC fonts, including face selection, character coverage, fallback, advance
   widths, line metrics and pixels at WinCE dialog sizes. Test removal and cold
   restore of dynamically registered fonts. Evaluate the desktop font stack
   independently and replay the [egui and eframe patch checks](../../vendor/README.md)
   before adopting the newer renderer.
3. **Build-time macros.** Check whether the decoder and Metal backend can each
   move to a maintained macro crate through upstream updates. Verify PVRTC
   pixel order, alpha and small mips against the existing decoder. Compile the
   Metal configuration on an Apple target before accepting a change to that
   branch. Avoid maintaining the graphics backend locally just to rename a
   transitive crate.

## Reproduction

On Linux with Rust 1.90, 268 library tests, 23 CLI display-enabled tests,
6 shared snapshot tests and 5 PVRTC tests passed. The baseline font suite
passed 8 text tests and 2 GDI font checkpoint tests. The Linux desktop/CLI
build check and the Windows MSVC cross-target check passed. The Android
dependency tree excludes both desktop updates. The registry check found
no withdrawn versions among 564 registry entries in the resulting lockfile.

```sh
cargo audit --no-fetch --db /path/to/advisory-db
cargo test --locked -p pocket-library --lib --features release-updates
cargo test --locked -p pocket-cli --no-default-features --features display --bin pockethle
cargo test --locked -p pocket-snapshot --lib
cargo test --locked -p pocket-gles --lib pvrtc_tests
cargo check --locked -p pocket-desktop --all-targets -p pocket-cli
cargo check --locked --target x86_64-pc-windows-msvc -p minifb -p rustls-native-certs
```

The cross-target check covers the selected dependencies. Native
Windows certificate-store access, live GitHub release checks, interactive
X11 and Wayland windows, and game sessions require target-host validation.
