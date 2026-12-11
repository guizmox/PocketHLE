# PocketHLE — start here

PocketHLE runs Windows CE / Windows Mobile applications by **high-level
emulation**. The CPU backend executes guest ARM or MIPS code, and clean-room
Rust implements the core WinCE APIs and kernel services. The [Windows CE image
runtime](docs/WINCE-RUNTIME.md) also loads supported native ARM DLLs from
user-supplied filesystems and runs their code in the guest.

Desktop and Android route supported .NET Compact Framework games through
`pocket-netcf`, which shares graphics, audio and input services with native games.

**The full architecture reference is [`docs/AGENTS.md`](docs/AGENTS.md). Read it
before changing anything.** It is the architecture entry point; GPU implementation contracts are consolidated
in [`docs/GPU.md`](docs/GPU.md). Read both before changing rendering. It documents the
invariants that are not recoverable from reading any single source file — the
ones a plausible-looking refactor breaks — plus the address space, the three IAT
strategies, the dispatch path, the two presentation paths, the MSVC / CeGCC
toolchain split, and the synthetic message pump.

Four things worth knowing before you even open it:

* Dispatcher handler keys use a lower-case DLL name with the `.dll` suffix
  and preserve the case of the exported symbol, as in
  `("coredll.dll", "MessageBoxW")`. See [the dispatcher invariant](docs/AGENTS.md#1-non-negotiable-invariants).
* `frame_counter=0` after an otherwise clean run is a *presentation* problem,
  not a CPU one.
* A game that stops producing frames but exits *cleanly* may be hitting the
  CLI's 240-message cap. Cops & Robbers is auto-unlimited by default; for
  other titles, re-run with `--message-budget 0` before touching rendering.
* Comments in this codebase explain *why a specific game needs this*, naming the
  title. Match that.

```bash
cargo build --release -p pocket-cli --features unicorn   # → target/release/pockethle
cargo test --workspace
cargo clippy --workspace --all-targets
```

Do not commit unless asked, and never push directly to the target branch —
changes go through a Pull Request.
