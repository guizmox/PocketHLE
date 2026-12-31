# PocketHLE changes to cab 0.6.0

Source: the published cab 0.6.0 crate. The upstream license is included.
Examples, integration tests and their development dependencies are omitted.

## Clipped MSZIP frames

Some Pocket PC packers cap the compressed size of a data block at 32,768 bytes.
A full frame of incompressible data needs a few bytes more, so its DEFLATE
stream ends early. The block checksum covers the clipped bytes and is valid.
Upstream then rejects the whole cabinet for a loss of 4 to 12 bytes.

`decompress_block` completes the frame with zeros and logs a warning. This is
the behavior of libmspack's MSZIP repair mode. It applies only when the
compressed size and the declared output size are both exactly one full frame
and the stream has no end marker. Every other size mismatch remains an error.

## Explicit elided lifetimes

Five signatures name the borrowed lifetime (`FileReader<'_, R>` and similar).
CI denies Rust warnings, and `mismatched_lifetime_syntaxes` rejects the upstream
spelling. The types are unchanged.
