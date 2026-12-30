# THPS2 on the Intel 2700G profile

## Reproduction

The starting point was PocketHLE `8698fa8` running the Windows Mobile
hardware-accelerated version under Unicorn ARM. The restored hangar scene
showed 1:35 on the clock. The active EGL context used the Intel 2700G
profile, RGB565, 640 × 480, native scale and no multisampling. The host
used Mesa llvmpipe. These observations describe emulation, without a
physical X51v reference.

Hold Down to brake and turn right, left, then right. Watch the light panel
behind the glass, the sign above the blue graffiti and the stickers on
the wooden ramp. In the recorded run, frame 0 was the first framebuffer
after restore. Down stayed held. Right was down on frames 10–26 and
70–80, Left on 31–65.

## Depth decisions

The game submitted four-component fixed-point positions. With identity
modelview, the observed projection mapped input Z and W to
`Zclip = -2Z - W` and `Wclip = W`. The default depth range therefore
gave `-Z/W` at each vertex. The game used GEQUAL, so larger window
depths passed. The table gives interpolated depths in units of 1/65536
at pixel centers, with coordinates measured from the top left.

| Frame | Pixel | First surface | Second surface | Effect |
| --- | --- | --- | --- | --- |
| 15 | 475, 62 | Panel 96.035 | Wall 96.013 | The old color replay painted the wall over the panel before the glass drew. |
| 19 | 600, 14 | Sign 324.969 | Metal siding 316.515 | The same replay cut into the sign. |
| 10 | 37, 133 | Wood 342.043 | Sticker 338.713 | The sticker fails the guest test. Removing the replay hides this part of the sticker. |

The first two cases require rejecting a hidden surface. The third shows
why a single tolerance cannot preserve every decal. Even without replay,
rounded vertex depths can make surfaces cross. A diagnostic using only
reciprocal W lost the ramp targets. At frame 10, pixel (96, 147), the
target had greater window depth than the wood (347.808 versus 330.046)
but smaller interpolated reciprocal W (0.19587 versus 0.19696).

## Regression checks

The synthetic checks exercise both depth directions, draw orders and
homogeneous rescaling. They run without game files. The native check
requires desktop GL and GLES.

```sh
cargo test --locked -p pocket-gles intel_projected_depth -- --include-ignored --test-threads=1
```

See [projected depth](../../docs/GPU.md#intel-2700g-projected-depth).
