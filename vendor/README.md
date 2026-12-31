# Vendored Rust crates

The workspace [Cargo manifest](../Cargo.toml) selects local patches and
`pocket-snapshot` depends directly on the vendored codec. The release links and SHA-256 values below identify
the original crates.io archives. The revisions come from each archive's
`.cargo_vcs_info.json`. Use the packaged sources as the comparison baseline
because Cargo packages may differ from their source checkouts. For media,
examples and manuals omitted from a crate, follow its upstream revision below.

| Published crate | Upstream revision | Published archive SHA-256 |
| --- | --- | --- |
| [unicorn-engine-sys 2.1.5][unicorn] | [`9efb73db65a789def3a0c2a5e3c6825660cc92b1`][unicorn-rev] | `685282714d35a6fbfed0ae14d81bb11c91838bc7a165cac778321679a7bb91d8` |
| [newtua-nsis 0.1.1][nsis] | [`53db0a1442c10ce099ea66ce37a916de108d68c8`][nsis-rev] | `3e8ed258cbbc805e54d86e16f46fba7763c4e1cd402cc0a1126f56b927ef5e94` |
| [rmp3 0.3.1][rmp3] | [`e47c3ee1c060c2c8b2e2f4ddcb7e6c79be75fb49`][rmp3-rev] | `d3d9fb2c89a819645c57007782fd4db5bfa1abe290e1df5f530a441dc21ab1ad` |
| [cab 0.6.0][cab] | [`1675e33776a38c3706b5b4679a178a16382295d9`][cab-rev] | `171228650e6721d5acc0868a462cd864f49ac5f64e4a42cde270406e64e404d2` |
| [eframe 0.27.2][eframe] | [`014327e36535deeca0839b6aca2646191f2bd2fb`][egui-rev] | `020e2ccef6bbcec71dbc542f7eed64a5846fc3076727f5746da8fd307c91bab2` |
| [egui 0.27.2][egui] | [`014327e36535deeca0839b6aca2646191f2bd2fb`][egui-rev] | `584c5d1bf9a67b25778a3323af222dbe1a1feb532190e103901187f92c7fe29a` |
| [grovedb-bincode 2.1.0][grovedb-bincode] | [`52ae761f86c7c26215755f282dc52b19cc20e30c`][grovedb-bincode-rev] | `ce912028682ecc5870a5ad609ea456b76b0bf4ec1ba1eb649400b64ff73a7782` |

## Unicorn CPU backend

`pocket-cpu` uses a [Unicorn 2.1.5 fork][unicorn-rev] for guest execution.
The crate builds the bundled
native sources and exposes a build-time jump-cache size. The fork also carries
ARM translation and floating-point fast paths, memory and TLB changes, and
code-hook lookup caching. Use the [architecture contracts](../docs/AGENTS.md#always-on-execution-optimizations)
for the current invariants and the [fork notes](unicorn-engine-sys/POCKETHLE.md)
for ARM timing assumptions and the jump-cache comparison. Keep the existing Android architecture
feature selection when updating the backend.

The manifest declares GPL-2.0. Bundled notices include
[COPYING](unicorn-engine-sys/COPYING), [COPYING.LGPL2](unicorn-engine-sys/COPYING.LGPL2),
[COPYING_GLIB](unicorn-engine-sys/COPYING_GLIB), [QEMU COPYING](unicorn-engine-sys/qemu/COPYING)
and [QEMU LICENSE](unicorn-engine-sys/qemu/LICENSE). The published 2.1.5 archive
also contains `qemu/COPYING.LIB` (LGPL 2.1). That path is absent from the local
tree and its contents differ from the bundled `COPYING*` files. Track restoration
of the upstream file as a separate packaging change.

## Legacy NSIS installers

`newtua-nsis` exposes a bounded decoder for legacy headerless bzip2 streams.
The [PocketHLE installer caller](../crates/pocket-library/src/installer/nsis_bzip.rs)
owns container parsing, checksum checks and the remaining output budget. Preserve
these checks and the decoder's output limit when updating.

The manifest declares LGPL-3.0-or-later. See [COPYING](newtua-nsis/COPYING) and
[COPYING.LESSER](newtua-nsis/COPYING.LESSER).

## Cabinet decoder

`cab` checks MSZIP stream completion, decoded length and optional Adler-32
trailers before updating the decompression dictionary. See the [fork notes](cab/POCKETHLE.md)
and [MIT license](cab/LICENSE).

## MP3 playback and snapshots

`rmp3` exposes pointer-free Layer III decoder state for the
[WinCE VFS snapshot](../crates/pocket-kernel/src/vfs_snapshot.rs). The wrapper
initializes decoder and frame metadata, and the bundled minimp3 clears unused
synthesis lanes so the saved state is deterministic. See the [fork notes](rmp3/POCKETHLE.md).

The manifest declares CC0-1.0. See the [crate license](rmp3/LICENSE) and
[bundled minimp3 license](rmp3/ffi/minimp3/LICENSE).

## Desktop input and presentation

Update `eframe` and `egui` together. The native Glow integration in `eframe`
uses the local `egui` runtime option `repaint_on_input` for image-driven Run
updates. The option defaults to enabled, is excluded from serialization, and
also controls automatic tooltip polling. Keep pointer and keyboard event
delivery, explicit repaint requests and normal menu behavior working.
The [eframe patch note](eframe/POCKETHLE-PATCH.md) records an earlier tracing
iteration. See the [graphics evidence](../docs/history/GRAPHICS-EVIDENCE.md#desktop-input-stutter)
and the current [eframe notes](eframe/POCKETHLE-NOTES.txt) and
[egui notes](egui/POCKETHLE-NOTES.txt) for the later repaint changes.

Both manifests declare MIT OR Apache-2.0. See the eframe
[MIT](eframe/LICENSE-MIT) and [Apache-2.0](eframe/LICENSE-APACHE) texts and the
egui [MIT](egui/LICENSE-MIT) and [Apache-2.0](egui/LICENSE-APACHE) texts.

## Checkpoint codec

[GroveDB's bincode fork](grovedb-bincode/GROVEDB.md) supplies the maintained
Serde implementation. PocketHLE uses its fixed-width little-endian configuration.
The [local decoder change](grovedb-bincode/src/de/decoder.rs) adds a budget
derived from the length of the current archive record. Keep the byte claim
before allocating heap-backed strings and byte buffers. The local manifest
omits upstream development dependencies and test and benchmark targets. See the
[MIT license](grovedb-bincode/LICENSE.md).

## Token-pasting compatibility

The [local `paste` package](paste-compat/src/lib.rs) re-exports the three macros
from [pastey 0.2.3][pastey]. It preserves the dependency interface used by
`texture2ddecoder` and `metal` without carrying the archived macro code.
Check the decoder on Linux and the Metal branch on an Apple host before
upgrading the macro implementation. Remove the adapter when neither consumer
imports the legacy package.

## Updating a fork

1. Download the old and candidate `.crate` archives from crates.io. Verify
   both SHA-256 values against the registry index and record the versions and
   source revisions from `.cargo_vcs_info.json`.
2. Compare the extracted old release with the current local copy. Review source
   and build changes, package metadata and bundled notices. Reapply the changes
   the emulator still needs to the candidate release and document which
   behaviors the candidate already provides.
3. Keep the local overrides and resolve the candidate version in the workspace.
   Verify the lockfile diff and check Cargo metadata for the resolved local paths
   and feature selection.
4. Run the package checks below from the workspace root. Record the platform,
   backend, fixtures and results for each run. Use the
   [build guide](../docs/BUILD.md) for native platform prerequisites.

| Fork | Automated checks | Compatibility checks |
| --- | --- | --- |
| Unicorn | `cargo test --locked -p pocket-cpu --features unicorn` and `cargo test --locked -p pocket-core --features unicorn --test arithmetic_guest`. Run the [native checks](../tools/tests) for optimization, translation-block state and code hooks, and the [ARM diagnostics](../tools/hardware-diag/README.md). | Build the Windows and Android native targets. Exercise ARM and MIPS titles with the usual backend features. |
| newtua-nsis | `cargo test --locked -p pocket-library --lib installer`. | Import a known legacy NSIS installer and compare the extracted CAB and installed paths with the previous build. |
| rmp3 | `cargo test --locked -p pocket-kernel --lib mas_` and `cargo test --locked -p pocket-kernel --lib snapshot_preserves_mas_alias_and_partial_frame`. | Play MP3 audio through the emulated MAS device and resume a snapshot captured during playback. Compare the decoded audio before and after the update. |
| cab | `cargo test --locked -p pocket-cab` and the [standalone tests](cab/POCKETHLE.md#maintenance). | Verify that clipped frames cannot replace installed files and that valid cross-block references still decode. |
| eframe and egui | `cargo check --locked -p pocket-desktop --all-targets`. Run `cargo test --manifest-path vendor/egui/Cargo.toml --lib tooltip_repaint_tests` in a scratch checkout so the standalone manifest can generate its own lockfile. | Test native desktop presentation on Linux and Windows. Check menu tooltips, image-driven Run updates, input during a static guest image and fullscreen transitions. |
| grovedb-bincode | `cargo test --locked -p pocket-snapshot --lib` and `cargo test --locked -p pocket-core --features unicorn --lib snapshot`. | Read frozen native and managed checkpoints, verify the wire format against the previous writer, and check runtime decode bounds. |

[unicorn]: https://crates.io/crates/unicorn-engine-sys/2.1.5
[unicorn-rev]: https://github.com/unicorn-engine/unicorn/tree/9efb73db65a789def3a0c2a5e3c6825660cc92b1
[nsis]: https://crates.io/crates/newtua-nsis/0.1.1
[nsis-rev]: https://github.com/new-the-unarchiver/newtua-formats/tree/53db0a1442c10ce099ea66ce37a916de108d68c8
[rmp3]: https://crates.io/crates/rmp3/0.3.1
[rmp3-rev]: https://github.com/notviri/rmp3/tree/e47c3ee1c060c2c8b2e2f4ddcb7e6c79be75fb49
[cab]: https://crates.io/crates/cab/0.6.0
[cab-rev]: https://github.com/mdsteele/rust-cab/tree/1675e33776a38c3706b5b4679a178a16382295d9
[eframe]: https://crates.io/crates/eframe/0.27.2
[egui]: https://crates.io/crates/egui/0.27.2
[egui-rev]: https://github.com/emilk/egui/tree/014327e36535deeca0839b6aca2646191f2bd2fb
[grovedb-bincode]: https://crates.io/crates/grovedb-bincode/2.1.0
[grovedb-bincode-rev]: https://github.com/dashpay/grovedb/tree/52ae761f86c7c26215755f282dc52b19cc20e30c/grovedb-bincode
[pastey]: https://crates.io/crates/pastey/0.2.3
