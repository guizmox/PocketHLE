# Dependency compatibility follow-up, 2026-12-11

| RustSec notice | Outcome |
| --- | --- |
| [RUSTSEC-2025-0141](https://rustsec.org/advisories/RUSTSEC-2025-0141.html) | The workspace uses GroveDB's maintained bincode fork 2.1.0 in legacy fixed-width little-endian Serde mode. The shared [snapshot codec](../../crates/pocket-snapshot/src/lib.rs) preserves the record structure and the on-disk versions and streams data through the existing zlib envelope. A [small local decoder change](../../vendor/grovedb-bincode/src/de/decoder.rs) keeps the record's runtime byte budget. |
| [RUSTSEC-2024-0436](https://rustsec.org/advisories/RUSTSEC-2024-0436.html) | The [compatibility package](../../vendor/paste-compat/src/lib.rs) provides the existing macro imports through pastey 0.2.3. The old published `paste` implementation is absent from the resolved registry packages. The PVRTC decoder and Metal versions are unchanged. |
| [RUSTSEC-2026-0192](https://rustsec.org/advisories/RUSTSEC-2026-0192.html) | `ttf-parser` remains in the guest GDI and desktop UI stacks. The Skrifa prototype produced different RGB565 output for three bundled Tahoma glyphs under the same rasterizer. The project still uses Rust 1.90, while the desktop stack's upstream Skrifa migration in epaint 0.34 requires Rust 1.92. |

RustSec advisory-db commit
[`b6bd079`](https://github.com/RustSec/advisory-db/tree/b6bd079d7ce4e1ea314929f0f34728f9a4bef488)
reported zero vulnerability advisories and one maintenance notice in the
resulting workspace lockfile.

## Checkpoint compatibility

The shared tests include a fixed bincode 1.3.3 byte reference, a rejected
truncated sequence and a length-only reader that detects a premature read of an
oversized string payload. The separate comparison against bincode 1.3.3 passed
23 bidirectional round trips with identical bytes and rejected every proper
prefix of each sample. The samples covered signed 128-bit limits, multibyte
Unicode, optional values, maps, Serde byte buffers, and scalar widths.

The 26 native snapshot tests passed, including the frozen
`wince12-process-v1.bin` fixture and cold restore. Four ARM exception
integration tests also passed. Seven Compact Framework tests passed,
including the new synthetic checkpoint envelope and truncation test.
Three managed game tests require external executables and were skipped.

## Font comparison and acceptance gate

The probe compared 10,698 mapped glyphs in the 14 bundled TTF files. It sampled
Latin, Greek, Cyrillic and general punctuation, comparing unscaled horizontal
advances and unhinted outlines. It rendered both sets of outlines through
`ab_glyph` over the same bounds at 11, 12, 16 and 21 pixels per em, then
quantized white over black to RGB565 using the GDI blend rule. All sampled
advances matched. The output differed at one or more sampled sizes for
`ì` in Wine Tahoma Bold and `Ī` and `ī` in Wine Tahoma Regular.

Before changing the guest provider, check the corresponding outlines, actual
GDI line and fallback metrics, collection-face selection and snapshots with
registered fonts. Before changing the desktop provider, port the
[local egui/eframe changes](../../vendor/README.md#desktop-input-and-presentation)
and verify the workspace toolchain and platform builds.

## Platform validation

The Linux desktop and CLI checks passed, as did the Windows MSVC cross-target
check of the snapshot and GLES crates. The GLES suite passed 252 tests, with
91 ignored. The Android dependency tree resolves both replacement crates.
The Apple cross-target check of the macro exports passed. The full Metal probe
reached the Objective-C exception shim and needed the macOS SDK header
`objc/objc.h`. Native Metal and game execution require their target hosts.

```sh
cargo test --locked -p pocket-snapshot --lib
cargo test --locked -p pocket-core --features unicorn --lib snapshot
cargo test --locked -p pocket-core --features unicorn --test exception_guest
cargo test --locked -p pocket-netcf --lib
cargo test --locked -p pocket-gles --lib
cargo check --locked -p pocket-desktop --all-targets -p pocket-cli
cargo check --locked --target x86_64-pc-windows-msvc -p pocket-snapshot -p pocket-gles
```
