<!--
Copyright (C) 2026 PocketHLE Emulator Project
SPDX-License-Identifier: Apache-2.0 OR MIT
-->

# PocketHLE-Reborn

<p align="center">
  <img src="./frontends/pocket-desktop/assets/pockethle_logo.png" width="25%" alt="PocketHLE-Reborn logo with diagonal Reborn lettering" />
</p>

<p align="center">
  A high-level emulator for Windows CE, Pocket PC, Windows Mobile and Gizmondo games on Linux, Windows and ARM64 Android.
</p>

<p align="center">
  <a href="https://discord.gg/jDvzctQdFu">
    <img src="https://img.shields.io/badge/Discord-Join%20our%20Community-5865F2?style=for-the-badge&logo=discord&logoColor=white" alt="Join the PocketHLE-Reborn Discord community" />
  </a>
</p>

<p align="center">
  <strong>Join our Discord for development updates, compatibility discussions, support and community chat.</strong>
</p>

PocketHLE-Reborn is an actively developed fork of the original PocketHLE
project. We chose the name together with PocketHLE's original author,
j92580498-max, to make the two projects easy to distinguish.
[Original PocketHLE project](https://github.com/j92580498-max/PocketHLE).

## Install & Import

[Download PocketHLE-Reborn](https://github.com/guizmox/PocketHLE/releases)
for your device.

- **Windows** — Extract the Windows x86_64 ZIP and open `pockethle-gui.exe`.
- **Linux** — Extract the Linux x86_64 `.tar.gz` and run `pockethle-gui`.
- **Android (ARM64)** — Install the APK and open PocketHLE-Reborn.

Once the library opens, choose a guide below. It explains what to prepare
before you select **Import**.

You can play a game directly without installing a complete operating system.
Choose **GTShell** for the Gizmondo menus or **Windows CE image** for a Windows CE desktop.

| What do you want to import? | What you need |
| --- | --- |
| [A Gizmondo game](docs/GIZMONDO.md#imports-and-game-information) | A game ZIP or an `.exe` with its original data folders. |
| [A Gizmondo collection or demo card](docs/GIZMONDO.md#collections-and-demo-cards) | A ZIP or fixed `.vhd` card image. For a demo ZIP, choose between the card menu and separate games. |
| [GTShell (Gizmondo OS)](docs/GIZMONDO.md#gtshell-profiles) | A ready-made profile ZIP or your console dump to prepare one. A game card alone is insufficient. |
| [A Windows CE, Pocket PC or Windows Mobile game](README-DETAILED.md#using) | A game `.cab`, ZIP or [supported Windows installer](README-DETAILED.md#pocket-pc-installers), including some InstallShield PackageForTheWeb EXEs. Import the base game before separate add-ons. |
| [A Windows CE image](docs/WINDOWS-CE.md#import-and-launch) | An extracted ARM filesystem ZIP with `Windows/coredll.dll` (CE 2.11, 3, 4, 5 or 6). |

> [!WARNING]
> PocketHLE-Reborn is developed for research and educational purposes. It does not include Microsoft system files, firmware or game data. Use only legally obtained game copies and archives.

## Other guides

| If you want to… | Start here |
| --- | --- |
| Set up a Steam Deck | [Steam Deck guide](docs/STEAMDECK.md) |
| Change emulator or device settings | [Settings reference](docs/OPTIONS.md) |
| Configure controls | [Input profiles and bindings](docs/FRONTENDS.md#factory-input-profiles) |
| Run a .NET game | [.NET Compact Framework guide](docs/FRONTENDS.md#net-compact-framework-games) |
| Explore compatibility and project plans | [Detailed project guide](README-DETAILED.md) |
| Find another guide | [Documentation index](docs/README.md) |

## Info

PocketHLE-Reborn runs native ARM and MIPS games.

### Graphics compatibility

| API or library | Support |
| --- | --- |
| GDI, GAPI (`gx.dll`) and raw framebuffer access (`GETRAWFRAMEBUFFER`) | 2D drawing and direct screen updates |
| DirectDraw | Partial support for surfaces, blits and palettes |
| SDL 1.2 | Partial support for software surfaces |
| GapiDraw | Compatibility depends on the underlying Windows CE APIs the game uses |
| System.Drawing | Partial support in the .NET Compact Framework interpreter |
| OpenGL ES 1.0 and 1.1 | Common and Common-Lite profiles, with a software fallback |
| OpenGL ES 2.0 | Programmable rendering on the host GPU |
| EGL | Display, surface and context management for OpenGL ES |
| [Direct3D Mobile](docs/GPU.md#managed-direct3d-mobile) | Partial managed support for colored and textured triangles, indexed meshes, depth testing, directional and point lights. Native D3DM rendering remains unsupported. |

[GPU profiles](docs/GPU.md) cover generic OpenGL ES, NVIDIA GoForce 4500
and 5500, and Intel 2700G.

### Project influences

The project is inspired by [touchHLE](https://github.com/touchHLE/touchHLE) and [EKA2L1](https://github.com/EKA2L1/EKA2L1), with a launcher and library workflow influenced by [j2me-loader](https://github.com/nikita36078/j2me-loader).

## Games Tested

### Pocket PC / Windows Mobile

See the [PocketPC / Windows Mobile compatibility list](docs/COMPATIBILITY.md#pocketpc--windows-mobile)
for tested games, demos and applications.

### Gizmondo

See the [Gizmondo compatibility table](docs/GIZMONDO.md#reported-game-compatibility)
for game results and known issues. The [GTShell guide](docs/GIZMONDO.md#gtshell-profiles)
covers shell setup and Bluetooth file transfer.

### Gameplay screenshots

| Asphalt 4 Elite Racing | Call of Duty 2 |
| :---: | :---: |
| ![Asphalt 4 gameplay](proof/games/asphalt-4-elite-racing.jpg) | ![Call of Duty 2](proof/games/call-of-duty-2.jpg) |

| Zuma Deluxe | Bejeweled |
| :---: | :---: |
| ![Zuma Deluxe](proof/games/zuma-deluxe.jpg) | ![Bejeweled](proof/games/bejeweled.jpg) |


## License

PocketHLE-Reborn is dual-licensed under [Apache-2.0](LICENSE-APACHE) **OR** [MIT](LICENSE-MIT), at your option.

## Contributing

[Build PocketHLE-Reborn from source](docs/BUILD.md).

Bug reports, compatibility results, API traces and pull requests are welcome. Please include the game version, target screen size, frontend, CPU backend, command line and relevant logs or frame captures when reporting a problem.

Join the [PocketHLE-Reborn Discord community](https://discord.gg/jDvzctQdFu) for development updates, compatibility discussions and support.

## Special Thanks

* [touchHLE](https://github.com/touchHLE/touchHLE) for the high-level emulation model and project inspiration;
* [EKA2L1](https://github.com/EKA2L1/EKA2L1) for another practical HLE-oriented emulator architecture;
* [j2me-loader](https://github.com/nikita36078/j2me-loader) for launcher and library UX inspiration;
* [Katamaran21](https://github.com/Katamaran21/PocketHLE-GTShell) for GTShell support and the initial WinCE implementation;
* Nekomo, OLego, TimofeyLednev, Benoît (FX-man), Jérôme (SoldatGG), Tim (Firefly), Marat, torrenia, raptor264, and FannyBaws.
* the PocketHLE-Reborn contributors and testers who provide legally obtained software, traces and compatibility reports.
