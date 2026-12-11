# VFSTEST v5 — ARM virtual filesystem diagnostic

Run **Files and storage (VFS)** from the single
[HARDWARE DIAG application](../../README.md), then run again after restarting
PocketHLE. Inspect the detailed `\Flash Disk\VFSTEST.TXT` report under the
configured library root. The same suite tests files, volumes and interprocess
operations; it does not require importing a separate VFSTEST title.

Suite-specific version numbers and check counts below describe their named
fixture revisions. Read the current integrated reports for the running build;
these counts are not an assertion that a new build was executed on every host.

The v5 fixture's expected summary in either card mode is:

```text
VFSTEST_RESULT PASS checks=0x00000082 failures=0x00000000
```

The original 103 checks cover CreateFileW dispositions, CRT r+/w+/a/a+ modes, local/remote
sharing and duplication, errors and invalid/protected output pointers, searches
and attributes, actual directory deletion, moves without overwriting and negative
file-position changes. They also check shared RAM files, volume accounting, the
32 MiB Flash quota, refusal to write when full, and space reclaimed by truncation
or deletion without charging NAND storage against RAM.

The diagnostic uses its `\Flash Disk\PocketHLE-VFS-PROBE` directory and report, plus `PocketHLE-VFSTEST-PERSIST-v3.bin`.
If the directory already exists, it refuses to start to avoid deleting unknown
files. On success, it removes its temporary files/directories and keeps the
report and its dedicated 12-byte persistence marker. An existing report is replaced.
The report records the SD card's access mode in `INFO card.mode`. On a read-only
card it checks that WinCE refuses creation and write access. On a writable card,
such as one imported into a GTShell profile, it creates, writes, reads back and
removes a dedicated probe in the suite directory. An existing probe is kept and
reported as a test failure. The suite leaves the bundled `asset.bin` and game
saves untouched.

The 64 MiB NAND model reserves 32 MiB for the OS and provides 32 MiB for Flash Disk.
Storage capacity is separate from the RAM budget. The SD volume has a synthetic
capacity rounded up to a power of two, at least 64 MiB, according to its content;
it does not detect physical card capacity. Additional attributes are shared during
a session; full persistence across restarts is not implemented. This diagnostic
validates audited faults and does not cover every WinCE file API.

Build without the proprietary SDK:

```text
python tools/hardware-diag/suites/vfs/build.py --clang clang --lld ld.lld
```

Private fixture output: `tools/hardware-diag/suites/vfs/dist/PocketHLE-VFSTEST.zip`.
Use the integrated archive for the public diagnostic menu.
The native regression executes ARM twice in each card mode and checks cleanup
and RAM accounting:

```text
cargo test -p pocket-core --no-default-features --features arm-diagnostics --test ram_guest native_arm_vfs -- --nocapture
```

Reference WinCE contracts:

- https://learn.microsoft.com/en-us/previous-versions/ms959950(v=msdn.10)
- https://learn.microsoft.com/en-us/previous-versions/ms961237(v=msdn.10)
- https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms891933(v=msdn.10)
- https://learn.microsoft.com/en-us/previous-versions/ms890887(v=msdn.10)

Version 2 retains all 103 checks and the strict quota.nand_not_ram comparison.
It initializes both GlobalMemoryStatus buffers before measuring and adds
INFO quota.ram_before / ram_after / total_before / total_after to the report.
This distinguishes RAM page changes from NAND charges; no tolerance turns a
failed assertion into a pass.

## Version 3 lifecycle and persistence checks

Adds 64 create/write/flush/duplicate/close/read/delete cycles, closed-handle
errors, share leases surviving the original handle, and exact RAM/Flash refunds.
A dedicated persistence marker records successful runs. On the second run,
`INFO persistence.prior_successful_runs=0x00000001` confirms the first marker
survived; after an emulator restart it tests restart persistence too.
Malformed or foreign marker data makes the test fail without overwriting it.
Only a fully successful run advances the marker. To reset the diagnostic,
remove only its marker after inspecting the report; no game save is used.
The updated complete run has 108 checks (0x6c). A first successful run alone
does not establish restart persistence.


## Version 4: integrity and boundary checks

The complete successful run now has **130 checks (0x82)**, retaining v3's
persistence marker for compatibility. Adds a 12,291-byte patterned binary
stdio round trip, element counts, position, explicit flush, EOF, a patch
crossing a 4 KiB boundary, invalid seek without cursor movement, closed-stream
errors, write refusal through a read-only stream and full verification after
reopening. Also tests a Unicode filename, zero-length I/O and a sparse gap
across a page boundary. No game save is modified.

See [the historical storage/memory report](../../../../docs/history/VALIDATION.md#storage-memory-validation-2026-10-19) for the host failure/forced-exit tests, execution
status and remaining platform checks. These guest additions require rebuilding
the diagnostic; an older installed ZIP does not acquire them from a GUI rebuild.
