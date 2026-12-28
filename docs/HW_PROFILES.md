# Hardware profiles in TOML

A game selects a **device**. The device names a CPU and optionally a GPU by ID.
Several devices can use the same component. Changing it affects all of them.
[Unicorn ARM CPU](OPTIONS.md#how-cpu-speed-profiles-work) stays first and runs
without timing profiles.

## Create a profile

1. Open **Settings → Platforms → Hardware profiles** on Desktop or Android.
   Export a similar profile. On Android, tap the entry to see its actions.
2. Edit the complete TOML file in a text editor. Give each new component a
   fresh `id`. Import the CPU and GPU before the device, or reuse existing IDs.
3. Choose **Import device**. This example reuses two built-in components.

   ```toml
   id = "my_handheld"
   name = "My handheld"
   platform = "pocketpc"
   cpu = "pxa270_624"
   gpu = "intel2700g"
   ```

4. **Fully close and reopen PocketHLE**, then select the device under
   **Processor profile** at import or in the game's settings. Only native ARM
   PocketPC/WinMobile games use this list.

PocketHLE installs defaults in `profiles/{cpu,gpu,devices}/` under the
[library root](VFS.md#library-root). To edit an existing profile, change its
file there and restart. Import never overwrites an ID. Invalid files trigger
a warning. Built-in profiles fall back to their bundled values.

**Reset** restores a built-in file. Restart PocketHLE to load its original
values. **Delete** is available only for custom profiles. Remove device
references before deleting a CPU or GPU. Deleting a device lists affected
games first. On confirmation, the device leaves the list immediately and
those games return to Unicorn with their saved GPU choices.
[Snapshots](SNAPSHOTS.md#verified-restore-and-emulation-requirements) check
the effective calibration.

## File rules

One UTF-8 `.toml` file per profile, at most 16 KiB. Each requires an `id` of
1–32 lowercase ASCII letters, digits, hyphens or underscores, unique within
its type. `unicorn` is reserved. References use IDs, so filenames can change.
Unknown keys are rejected. Numeric fields are integers from 0 to 4,294,967,295
unless further restricted below. Fields are required unless marked optional.

### Device

See the [Axim](../profiles/devices/pxa270_624_intel2700g.toml) and
[Gizmondo](../profiles/devices/gizmondo.toml) files.

| Key | Meaning |
| --- | --- |
| `name` | Unique device label, one line, 1–128 UTF-8 bytes. Blank names and control characters are rejected. |
| `platform` | `"pocketpc"` or `"gizmondo"`. Only device ID `gizmondo` uses the latter and the existing speed checkbox. |
| `cpu`, `gpu` | Existing component IDs. Omit `gpu` for 2D only. Gizmondo requires a GPU with the `goforce4500` driver, reserved for that console. |
| `order` | Optional, 0–65,535, default 0. PocketPC devices sort by order, then name and ID. |

### CPU

Start from [PXA270](../profiles/cpu/pxa270_624.toml) or [Gizmondo](../profiles/cpu/gizmondo.toml).
The [timing model](../vendor/unicorn-engine-sys/POCKETHLE.md#experimental-pacing)
charges translated blocks, helper calls and memory activity. Changing MHz
alone leaves bulk transfer rates unchanged.

| Top-level key | Meaning |
| --- | --- |
| `processor` | Identity reported to the guest. Choose `sa1110`, `s3c2440`, `pxa255`, `pxa270_520` or `pxa270_624`. |
| `mhz`, `units_per_cycle` | Positive clock and timing precision. Their product times 500 must fit 32 unsigned bits. |
| `block`, `instruction`, `divide_extra`, `float_extra` | Units per block, per instruction and extra for division or floating point. Each 0–255, with `instruction` at least 1. Divide by `units_per_cycle` for cycles. |
| `single_ops` | Five cycle costs in order for F32 add/subtract, multiply, integer conversion, precision conversion and comparison. Each scaled by `units_per_cycle` must fit 0–255. |
| `fill_mb_s`, `copy_mb_s` | Positive bulk fill and copy rates in decimal MB/s. |

The required `[cache]` table uses 32-byte lines. Each cycle cost multiplied
by `units_per_cycle` must fit 32 unsigned bits.

| Cache key | Meaning |
| --- | --- |
| `sets`, `ways` | Power of two from 1 to 32 sets, 1–64 ways, at most 1,024 lines. |
| `random_replace` | `true` for repeatable pseudo-random replacement, `false` for round-robin. |
| `write_slots`, `word_cycles` | 0–8 buffered writes. Zero selects write allocation. With buffering, optionally set positive cycles per 32-bit word, otherwise derived from fill speed. |
| `multi_setup` | 0–2 setup cycles for multiple-register transfers. |
| `measured_miss_cycles` | Optional `[line, page]` miss costs in cycles. Otherwise derived from copy speed. |
| `page_switch_cycles` | Extra cycles for refilling a line on a different resident page. |
| `mixed_pair_cycles`, `window_cycles` | Cost per paired code replacement and data fill, and observation window. Both positive or both zero to disable. |

Optional `[math]` fields cost 0–65,535 cycles each and default to zero.
`single_divide`, `double_arithmetic` and `double_divide` must also fit 0–1,023
after scaling by `units_per_cycle`. The remaining helper costs are
`transcendental`, `single_sqrt`, `integer_divide`, `signed_divide64` and `unsigned_divide64`.

### GPU

Compare the [minimal 2700G](../profiles/gpu/intel2700g.toml) with the
[measured GoForce 4500](../profiles/gpu/goforce4500.toml). The [render
queue](GPU.md#experimental-gles-1x-timing) charges the slower of geometry
and fill. Only the first two rows are required. Rates must be positive
when specified. Omit unmeasured rates.

| Top-level key | Meaning |
| --- | --- |
| `driver` | Implemented driver ID, `intel2700g`, `goforce5500` or `goforce4500`. Use a new GPU ID to change a built-in driver. |
| `triangles_per_second`, `pixels_per_second` | Base geometry and fill rates. |
| `strip_triangles_per_second` | Replaces the base rate for triangle strips. |
| `indexed_triangles_per_second`, `float_triangles_per_second` | Upper limits for indexed draws and floating-point positions. |
| `one_light_triangles_per_second`, `multi_light_triangles_per_second` | Override the resulting rate with one or at least two active lights. |
| `blended_pixels_per_second` | Fill rate with blending enabled. |
| `upload_kib_per_second`, `dxt1_kib_per_second` | Transfer rates in KiB/s for uncompressed texels and DXT1 blocks respectively. |
| `draw_us`, `texture_switch_us` | Minimum time per draw and cost per changed sampled texture in µs. Default 0. |
| `clear_us`, `extra_texture_us`, `reference_pixels` | Time in µs per cleared attachment or additional texture at the reference pixel count. Default 0. A nonzero time requires a positive count. |
| `sync_to_lcd` | Wait for LCD refresh at the default frame limit. Defaults to `false`. Only `goforce4500` accepts `true`. |
