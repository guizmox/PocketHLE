# PocketHLE changes to cab 0.6.0

The [vendor inventory](../README.md) records the crates.io archive checksum,
revision and MIT license. The packaged library and its unit tests are retained.
The local manifest omits the examples, integration tests and dependencies
specific to those targets. It keeps the unit test dependencies and adds
`adler2`, already present in the workspace lockfile.

## MSZIP integrity

A valid CFDATA checksum covers the stored bytes. It can therefore describe
a clipped stream. The original decoder also accepts an unfinished stream
when its output buffer fills exactly. In both cases an installer could
publish a file without having verified the end of the stream.

Each block must produce exactly its declared size (at most 32 KiB) and
reach DEFLATE StreamEnd. One spare output byte lets the decoder process
the end marker and detect excess output. The counters exclude the synthetic
stored block that initializes the sliding dictionary. The upstream fixtures
include streams with a four-byte big-endian Adler-32 trailer. Accept that
trailer only when it matches the decoded block. Reject all other extra bytes.

Only validated bytes enter the next dictionary. A dictionary initialization
failure returns InvalidData. The compression dispatcher preserves that error
and transfers the decoded vector directly. No missing bytes are synthesized.
The separate installation fallback for stale checksums in uncompressed
cabinets is unchanged.

## Folder offsets

The [MSI scanner](../../crates/pocket-library/src/installer/msi.rs) and
`Cabinet::read_file` use `FileEntry::uncompressed_offset()` for the same
folder position. Seeking to the end is valid. Seeking beyond it or decoding
a block with an inconsistent length returns `InvalidData`.

## Maintenance

Keep explicit borrowed lifetimes for Rust 1.90. Run
`cargo test --locked -p pocket-library --lib installer::msi` to cover
component scanning and folder boundaries.

Run `cargo test --locked -p pocket-cab` from the workspace. Its MSZIP tests
build cabinets with valid checksums, including a second block that references
the preceding dictionary. They check strict extraction and installation,
including preservation of existing files after a late failure. With the
original decoder, the unfinished full-length block passes extraction.

Run `cargo test --manifest-path vendor/cab/Cargo.toml --lib` in a scratch
checkout for upstream unit tests. The excluded crate generates its own
lockfile. Remove the patch when an upstream release passes both suites
with the same integrity guarantees.
