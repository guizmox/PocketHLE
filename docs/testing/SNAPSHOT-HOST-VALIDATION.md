# Native snapshot validation on Desktop

Historical evidence from two development increments tested on 18 November 2026,
starting from `8acdc23`. The current [snapshot contracts](../SNAPSHOTS.md) and
[WinCE record format](../SNAPSHOT-WINCE-FORMAT.md) describe supported behavior.

## Reproducing the important checks

- Use the Desktop test `external_game_device_snapshot_cold_restore` with
  `POCKETHLE_SNAPSHOT_TEST_LIBRARY` and `POCKETHLE_SNAPSHOT_TEST_GAME` set.
  Use a disposable library because the test overwrites the game's slot.
  `POCKETHLE_SNAPSHOT_TEST_CAPTURE_AFTER` sets the capture delay in seconds.
  Optional taps use `POCKETHLE_SNAPSHOT_TEST_TAPS` as
  `milliseconds:x:y;milliseconds:x:y` in guest coordinates. Optional keys use
  `POCKETHLE_SNAPSHOT_TEST_KEYS` as `milliseconds:virtual_key` with decimal
  WinCE key codes. Set `POCKETHLE_SNAPSHOT_TEST_OWNED_CONTEXT=1` to exercise the
  owned renderer without a shared UI context. Verify that a new emulator
  restores the slot and produces continued animation or gameplay.
- Exercise native GLES2 uniform identity across restore with the targeted Linux
  command below. The regression constructs a deterministic collision between
  saved guest and current native locations. It covers typed/array/matrix
  updates, repeated capture, independent programs, failed and successful relink,
  final release, and actual drawing.

```sh
EGL_PLATFORM=surfaceless cargo test --locked --release -p pocket-winceapi \
  --features unicorn-tests,video-static,audio-cpal --lib \
  gles2::renderer::uniforms:: -- --include-ignored --test-threads=1
```

## Historical findings

| Scenario | Observed result |
| --- | --- |
| Electopia attract mode, shared and owned contexts | Continued animation after both restores in both increments. Later restore-to-first-frame observations were 1.098 s shared and 1.213 s owned. |
| Unfinished Business, in-level | Continued in the level. It uses a supplied native ARM `zlib.dll`; use synthetic HLE guest API tests to exercise the checkpointable DEFLATE decoder. |
| Ball Busters, catalogued as Virtual Squash | Animated introduction continued. The selected executable was `Ball Busters.exe`. |
| Explicitly enabled native GLES2 tests | 13 passed in the first increment and 16 in the uniform-identity follow-up. |

Runs used Linux x86-64, Rust 1.90, headless Mesa llvmpipe with LLVM 19.1.7,
explicit test image readbacks, and silent audio fallback. The times are
individual runs on a software OpenGL driver with ordinary disk caching. The
next [validation records](README.md) document later coverage and limits.
The original [first record](https://github.com/guizmox/PocketHLE/blob/a423997/docs/testing/SNAPSHOT-PHASE3-2026-11-18.md)
and [uniform follow-up](https://github.com/guizmox/PocketHLE/blob/a423997/docs/testing/SNAPSHOT-PHASE4-2026-11-18.md)
retain the full logs and measurements.
