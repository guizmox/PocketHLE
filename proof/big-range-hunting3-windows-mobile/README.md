# Big Range Hunting 3D — Windows Mobile proof

## Root cause

The CAB is a native ARM Windows Mobile / Windows CE application. The baseline did not fail in the framebuffer loop: it crashed during C++ runtime initialization before the first draw. The game's `??_L` constructor callback created a Windows Media Player COM object with `CoCreateInstance`, but PocketHLE returned `E_NOTIMPL` and left the output interface pointer null. The next virtual call dereferenced address `0x00000000`, so `frame_counter` stayed at `0`.

## Fix

- Added a resident `ole32.dll` dynamic-export module.
- Implemented the Windows Media Player COM activation path used by this game, including a valid vtable and safe child-interface stubs.
- Kept the existing GAPI/GDI framebuffer and message-pump presentation path intact; successful initialization now reaches repeated rendered frames.
- Added the OLE32 module to `LoadLibraryW` and `GetProcAddress` resolution.

The COM class and interface identifiers match the Windows Media Player Mobile SDK interface used by the binary. Microsoft documents `CoCreateInstance` as the supported way to create the Windows Media Player object and documents the player interface methods separately. The repository's existing Windows Mobile fixes use the same pattern: replace the failing platform contract, then prove non-zero framebuffer progress with the tap helper.

## Verification

Build:

```text
cargo check -p pocket-cli --no-default-features --features unicorn
cargo build --release -p pocket-cli --no-default-features --features unicorn
```

Focused tests:

```text
cargo test -p pocket-winceapi --no-default-features
cargo test -p pocket-kernel --no-default-features
cargo test -p pocket-cli --no-default-features --features unicorn
```

All tests passed: pocket-winceapi 97/97, pocket-kernel 89/89, pocket-cli 9/9.

Baseline run: `baseline.log` records `READ unmapped at guest address 0x00000000`, with `frame_counter=0`, immediately after the null COM object path.

Fixed run through `tools/ai-tap-sequence.py`. For a new run, set `--dump-frames-to` to a separate directory.

```text
python3 tools/ai-tap-sequence.py \
  /home/.z/chat-uploads/BigRangeHunting3-f0babecab5be.cab \
  --pockethle target/release/pockethle \
  --cpu unicorn \
  --max-slices 20000000 \
  --instructions-per-slice 1000000 \
  --message-budget 0 \
  --tap 120,190 \
  --dump-frames-to proof/big-range-hunting3-windows-mobile/frames \
  --max-frames 5
```

Result: **PASS** — exit status 0, clean emulator exit, 5 framebuffer captures, final `frame_counter=125`, and no CPU fault. `ai-tap-sequence.log` contains the complete helper output. The final 240×320 screenshot is available as [PNG](frames/frame_000004.png) and as a [lossless PPM](frames/frame_000004.ppm).

A separate trace run at `--screen 320x240` also exited cleanly with `frame_counter=7`; `landscape-run.log` and `api-trace.jsonl` preserve that run and demonstrate that the emulated display reports the requested dimensions.

## Evidence

![Fixed gameplay capture](frames/frame_000004.png)

The baseline capture is black because no frame was rendered; the fixed capture shows the Windows Mobile orientation warning dialog and its complete interface, which is the game's first reachable screen after the initialization fix. The warning is an application-level portrait/landscape guard, not an emulator crash.


## Archived numbered frames

Each manifest records the original frame names and order, the retained file
for each frame, and the SHA-256 of the original bytes. Use Python 3 from
the repository root to verify the retained files and recreate the sequence.

- [PPM manifest](frames/ppm-frames.tsv) for 5 frames, with 2 distinct files.
  `python proof/restore-capture-series.py proof/big-range-hunting3-windows-mobile/frames/ppm-frames.tsv big-range-hunting3-windows-mobile-ppm-restored`
- [PNG manifest](frames/png-frames.tsv) for 5 frames, with 2 distinct files.
  `python proof/restore-capture-series.py proof/big-range-hunting3-windows-mobile/frames/png-frames.tsv big-range-hunting3-windows-mobile-png-restored`

[Original files at the audited revision](https://github.com/guizmox/PocketHLE/tree/5f2d276adc6102bb981f067d0919e54a37184f38/proof/big-range-hunting3-windows-mobile/frames).
