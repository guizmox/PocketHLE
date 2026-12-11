# Dungeon and Hero — Windows Mobile proof

The supplied `Dungeon_and_Hero_105-443960a4a66f.cab` was run with PocketHLE's ARM Unicorn backend.

## Acceptance run

The command records the original run. For a new run, set
`--dump-frames-to` to a separate directory.

```text
python3 tools/ai-tap-sequence.py Dungeon_and_Hero_105-443960a4a66f.cab \
  --pockethle target/release/pockethle \
  --cpu unicorn \
  --max-slices 5000000 \
  --instructions-per-slice 1000000 \
  --message-budget 240 \
  --tap 120,260 \
  --tap 80,180 \
  --dump-frames-to proof/hotfield-windows-mobile/final-105-frames \
  --max-frames 60
```

Result: **PASS**. The rebuilt emulator exited cleanly, rendered 60 framebuffer snapshots at 240x320, and reached `frame_counter=216`.

The fix preserves `MK_LBUTTON` in `wParam` for `WM_LBUTTONUP`. Windows Mobile games that handle touchscreen release through the standard Win32 mouse-message path rely on this button-state bit.

`dungeon-and-hero-final.png` is the final captured framebuffer.

## Archived frame sequence

The capture produced 60 PPM files. [The manifest](final-105-frames/manifest.tsv) records
all 60 names in capture order, the retained file for each frame, and the SHA-256
of the original bytes. Three PPMs are retained in
[`final-105-frames/`](final-105-frames/), and the sequence shares its first
frame with the [NeoTiles capture](../neotiles/frame_000000.ppm).

To recreate the full sequence in a new directory, run this from the repository
root with Python 3:

```text
python proof/restore-capture-series.py proof/hotfield-windows-mobile/final-105-frames/manifest.tsv hotfield-restored
```

The script verifies the retained files before copying them under the original
names. Use the restored directory when a tool expects one PPM per frame.
The original tree is also available at
[the audited revision](https://github.com/guizmox/PocketHLE/tree/5f2d276adc6102bb981f067d0919e54a37184f38/proof/hotfield-windows-mobile/final-105-frames).
