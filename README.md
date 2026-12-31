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
  <a href="#gameplay-screenshots">
    <picture>
      <source media="(prefers-reduced-motion: reduce)" srcset="./proof/games/showcase-static.webp" />
      <source media="(max-width: 600px)" srcset="./proof/games/showcase-mobile.webp" />
      <img src="./proof/games/showcase.webp" alt="Richard Burns Rally, Trailblazer, Call of Duty 2 and more. Browse all 52 screenshots." />
    </picture>
    <br />Explore all 52 screenshots
  </a>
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
| [A Windows CE, Pocket PC or Windows Mobile game](README-DETAILED.md#using) | A CAB, ZIP, RAR or [supported Windows installer](README-DETAILED.md#pocket-pc-installers) (EXE or MSI). Import the base game before separate add-ons. |
| [A Windows CE image](docs/WINDOWS-CE.md#import-and-launch) | An extracted ARM filesystem ZIP with `Windows/coredll.dll` (CE 2.11, 3, 4, 5 or 6). |

> [!WARNING]
> PocketHLE-Reborn is developed for research and educational purposes. It does not include Microsoft system files, firmware or game data. Use only legally obtained game copies and archives.

## Other guides

| If you want to… | Start here |
| --- | --- |
| Set up a Steam Deck | [Steam Deck guide](docs/STEAMDECK.md) |
| Change emulator or device settings | [Settings reference](docs/OPTIONS.md) |
| Build your own CPU & GPU profiles | [Hardware profiles in TOML](docs/HW_PROFILES.md) |
| Import a shader or adjust it for one game | [Shaders](docs/OPTIONS.md#shaders) |
| Configure controls | [Input profiles and bindings](docs/FRONTENDS.md#factory-input-profiles) |
| Explore compatibility and project plans | [Detailed project guide](README-DETAILED.md) |
| Find another guide | [Documentation index](docs/README.md) |

## Info

PocketHLE-Reborn runs native ARM and MIPS games as well as .NET Compact Framework games.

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
| Direct3D Mobile | Mipmaps, stencil tests, render targets and 2× or 4× display antialiasing |

[GPU profiles](docs/GPU.md) cover generic OpenGL ES, NVIDIA GoForce 4500
and 5500, and Intel 2700G.

### Project influences

The project is inspired by [touchHLE](https://github.com/touchHLE/touchHLE) and [EKA2L1](https://github.com/EKA2L1/EKA2L1), with a launcher and library workflow influenced by [j2me-loader](https://github.com/nikita36078/j2me-loader).

## Games Tested

### Pocket PC / Windows Mobile

See the [PocketPC/WinMobile compatibility list](docs/COMPATIBILITY.md#pocketpc--windows-mobile)
for tested games, demos and applications.

### Gizmondo

See the [Gizmondo compatibility table](docs/GIZMONDO.md#reported-game-compatibility)
for game results and known issues. The [GTShell guide](docs/GIZMONDO.md#gtshell-profiles)
covers shell setup and Bluetooth file transfer.

### Gameplay screenshots

<div align="center">
<table>
  <tr>
    <td align="center" width="50%"><a href="proof/games/asphalt-4-elite-racing.jpg"><img src="proof/games/asphalt-4-elite-racing.jpg" alt="Asphalt 4 Elite Racing" width="320" /></a><br />Asphalt 4 Elite Racing</td>
    <td align="center" width="50%"><a href="proof/games/electopia.png"><img src="proof/games/electopia.png" alt="Electopia" width="320" /></a><br />Electopia</td>
  </tr>
  <tr>
    <td align="center" width="50%"><a href="proof/games/call-of-duty-2.jpg"><img src="proof/games/call-of-duty-2.jpg" alt="Call of Duty 2" width="320" /></a><br />Call of Duty 2</td>
    <td align="center" width="50%"><a href="proof/games/trailblazer.png"><img src="proof/games/trailblazer.png" alt="Trailblazer" width="320" /></a><br />Trailblazer</td>
  </tr>
  <tr>
    <td align="center" width="50%"><a href="proof/games/zuma-deluxe.jpg"><img src="proof/games/zuma-deluxe.jpg" alt="Zuma Deluxe" width="320" /></a><br />Zuma Deluxe</td>
    <td align="center" width="50%"><a href="proof/games/age-of-empires.png"><img src="proof/games/age-of-empires.png" alt="Age of Empires" width="320" /></a><br />Age of Empires</td>
  </tr>
</table>
</div>

<details>
<summary><strong>Racing &amp; sports</strong></summary>

<div align="center">
<table>
  <tr>
    <td align="center" width="50%"><a href="proof/games/chicane-shizmo.png"><img src="proof/games/chicane-shizmo.png" alt="Chicane Shizmo" width="320" /></a><br />Chicane Shizmo</td>
    <td align="center" width="50%"><a href="proof/games/richard-burns-rally.png"><img src="proof/games/richard-burns-rally.png" alt="Richard Burns Rally" width="320" /></a><br />Richard Burns Rally</td>
  </tr>
  <tr>
    <td align="center" width="50%"><a href="proof/games/nfs-shift.png"><img src="proof/games/nfs-shift.png" alt="Need for Speed Shift" width="320" /></a><br />Need for Speed Shift</td>
    <td align="center" width="50%"><a href="proof/games/georally-ex.png"><img src="proof/games/georally-ex.png" alt="GeoRally EX" width="320" /></a><br />GeoRally EX</td>
  </tr>
  <tr>
    <td align="center" width="50%"><a href="proof/games/tony-hawks-pro-skater-2.png"><img src="proof/games/tony-hawks-pro-skater-2.png" alt="Tony Hawk’s Pro Skater 2" width="320" /></a><br />Tony Hawk’s Pro Skater 2</td>
    <td align="center" width="50%"><a href="proof/games/street-duel.png"><img src="proof/games/street-duel.png" alt="Street Duel" width="320" /></a><br />Street Duel</td>
  </tr>
</table>
<table>
  <tr>
    <td align="center" width="33%"><a href="proof/games/nfs-undercover.png"><img src="proof/games/nfs-undercover.png" alt="Need for Speed Undercover" width="320" /></a><br />Need for Speed Undercover</td>
    <td align="center" width="33%"><a href="proof/games/tiger-woods-pga-tour.png"><img src="proof/games/tiger-woods-pga-tour.png" alt="Tiger Woods PGA Tour Golf" width="320" /></a><br />Tiger Woods PGA Tour Golf</td>
    <td align="center" width="33%"><a href="proof/games/pocket-athlete.png"><img src="proof/games/pocket-athlete.png" alt="Pocket Athlete" width="320" /></a><br />Pocket Athlete</td>
  </tr>
</table>
</div>

</details>

<details>
<summary><strong>Action &amp; adventure</strong></summary>

<div align="center">
<table>
  <tr>
    <td align="center" width="50%"><a href="proof/games/assassins-creed.png"><img src="proof/games/assassins-creed.png" alt="Assassin’s Creed" width="320" /></a><br />Assassin’s Creed</td>
    <td align="center" width="50%"><a href="proof/games/spider-man-toxic-city.png"><img src="proof/games/spider-man-toxic-city.png" alt="Spider-Man Toxic City" width="320" /></a><br />Spider-Man Toxic City</td>
  </tr>
  <tr>
    <td align="center" width="50%"><a href="proof/games/asphalt-4.png"><img src="proof/games/asphalt-4.png" alt="Asphalt 4" width="320" /></a><br />Asphalt 4</td>
    <td align="center" width="50%"><a href="proof/games/xtrakt.png"><img src="proof/games/xtrakt.png" alt="Xtrakt" width="320" /></a><br />Xtrakt</td>
  </tr>
  <tr>
    <td align="center" width="50%"><a href="proof/games/battlestations-midway.png"><img src="proof/games/battlestations-midway.png" alt="Battlestations Midway" width="320" /></a><br />Battlestations Midway</td>
    <td align="center" width="50%"><a href="proof/games/conflict-vietnam.png"><img src="proof/games/conflict-vietnam.png" alt="Conflict Vietnam" width="320" /></a><br />Conflict Vietnam</td>
  </tr>
  <tr>
    <td align="center" width="50%"><a href="proof/games/colors.png"><img src="proof/games/colors.png" alt="Colors" width="320" /></a><br />Colors</td>
    <td align="center" width="50%"><a href="proof/games/hit-and-myth.png"><img src="proof/games/hit-and-myth.png" alt="Hit &amp; Myth" width="320" /></a><br />Hit &amp; Myth</td>
  </tr>
  <tr>
    <td align="center" width="50%"><a href="proof/games/call-of-duty-2-snow.png"><img src="proof/games/call-of-duty-2-snow.png" alt="Call of Duty 2" width="320" /></a><br />Call of Duty 2</td>
    <td align="center" width="50%"><a href="proof/games/quake-3.png"><img src="proof/games/quake-3.png" alt="Quake III Arena" width="320" /></a><br />Quake III Arena</td>
  </tr>
  <tr>
    <td align="center" width="50%"><a href="proof/games/cops-and-robbers.png"><img src="proof/games/cops-and-robbers.png" alt="Cops &amp; Robbers" width="320" /></a><br />Cops &amp; Robbers</td>
    <td align="center" width="50%"><a href="proof/games/siege.png"><img src="proof/games/siege.png" alt="Siege" width="320" /></a><br />Siege</td>
  </tr>
  <tr>
    <td align="center" width="50%"><a href="proof/games/brothers-in-arms-3d.png"><img src="proof/games/brothers-in-arms-3d.png" alt="Brothers in Arms 3D" width="320" /></a><br />Brothers in Arms 3D</td>
    <td align="center" width="50%"><a href="proof/games/prey-3d.png"><img src="proof/games/prey-3d.png" alt="Prey 3D" width="320" /></a><br />Prey 3D</td>
  </tr>
  <tr>
    <td align="center" width="50%"><a href="proof/games/chopper-fight.png"><img src="proof/games/chopper-fight.png" alt="Chopper Fight" width="320" /></a><br />Chopper Fight</td>
    <td align="center" width="50%"><a href="proof/games/spawn.png"><img src="proof/games/spawn.png" alt="Spawn" width="320" /></a><br />Spawn</td>
  </tr>
</table>
</div>

</details>

<details>
<summary><strong>Strategy, puzzles &amp; classics</strong></summary>

<div align="center">
<table>
  <tr>
    <td align="center" width="50%"><a href="proof/games/tomb-raider.png"><img src="proof/games/tomb-raider.png" alt="Tomb Raider" width="320" /></a><br />Tomb Raider</td>
    <td align="center" width="50%"><a href="proof/games/scummvm-monkey-island.png"><img src="proof/games/scummvm-monkey-island.png" alt="Monkey Island in ScummVM" width="320" /></a><br />Monkey Island in ScummVM</td>
  </tr>
  <tr>
    <td align="center" width="50%"><a href="proof/games/warcraft-2.png"><img src="proof/games/warcraft-2.png" alt="Warcraft II" width="320" /></a><br />Warcraft II</td>
    <td align="center" width="50%"><a href="proof/games/worms.png"><img src="proof/games/worms.png" alt="Worms" width="320" /></a><br />Worms</td>
  </tr>
</table>
<table>
  <tr>
    <td align="center" width="33%"><a href="proof/games/snails.png"><img src="proof/games/snails.png" alt="Snails" width="320" /></a><br />Snails</td>
    <td align="center" width="33%"><a href="proof/games/enigmo.png"><img src="proof/games/enigmo.png" alt="Enigmo" width="320" /></a><br />Enigmo</td>
    <td align="center" width="33%"><a href="proof/games/htc-teeter.png"><img src="proof/games/htc-teeter.png" alt="HTC Teeter" width="320" /></a><br />HTC Teeter</td>
  </tr>
</table>
<table>
  <tr>
    <td align="center" width="50%"><a href="proof/games/bejeweled.jpg"><img src="proof/games/bejeweled.jpg" alt="Bejeweled" width="320" /></a><br />Bejeweled</td>
    <td align="center" width="50%"><a href="proof/games/simcity-2000.png"><img src="proof/games/simcity-2000.png" alt="SimCity 2000" width="320" /></a><br />SimCity 2000</td>
  </tr>
  <tr>
    <td align="center" width="50%"><a href="proof/games/argentum.png"><img src="proof/games/argentum.png" alt="Argentum" width="320" /></a><br />Argentum</td>
    <td align="center" width="50%"><a href="proof/games/fade.png"><img src="proof/games/fade.png" alt="Fade" width="320" /></a><br />Fade</td>
  </tr>
</table>
</div>

</details>

<details>
<summary><strong>Systems, emulators &amp; demos</strong></summary>

<div align="center">
<table>
  <tr>
    <td align="center" width="33%"><a href="proof/games/gtshell.png"><img src="proof/games/gtshell.png" alt="GTShell 1.3.0021" width="320" /></a><br />GTShell 1.3.0021</td>
    <td align="center" width="33%"><a href="proof/games/windows-ce-6.png"><img src="proof/games/windows-ce-6.png" alt="Windows CE 6" width="320" /></a><br />Windows CE 6</td>
    <td align="center" width="33%"><a href="proof/games/qemu-win95.png"><img src="proof/games/qemu-win95.png" alt="QEMU for Pocket PC" width="320" /></a><br />QEMU for Pocket PC</td>
  </tr>
  <tr>
    <td align="center" width="33%"><a href="proof/games/agaju.png"><img src="proof/games/agaju.png" alt="Agaju" width="320" /></a><br />Agaju</td>
    <td align="center" width="33%"><a href="proof/games/oglesvirgin.png"><img src="proof/games/oglesvirgin.png" alt="Oglesvirgin" width="320" /></a><br />Oglesvirgin</td>
    <td align="center" width="33%"><a href="proof/games/jump.png"><img src="proof/games/jump.png" alt="Jump" width="320" /></a><br />Jump</td>
  </tr>
</table>
<table>
  <tr>
    <td align="center" width="50%"><a href="proof/games/goforce-5500.png"><img src="proof/games/goforce-5500.png" alt="GoForce 5500 demo" width="320" /></a><br />GoForce 5500 demo</td>
    <td align="center" width="50%"><a href="proof/games/geopod.png"><img src="proof/games/geopod.png" alt="Geopod" width="320" /></a><br />Geopod</td>
  </tr>
  <tr>
    <td align="center" width="50%"><a href="proof/games/fpse-ce.png"><img src="proof/games/fpse-ce.png" alt="FPSE CE" width="320" /></a><br />FPSE CE</td>
    <td align="center" width="50%"><a href="proof/games/pocket-quake.png"><img src="proof/games/pocket-quake.png" alt="Pocket Quake" width="320" /></a><br />Pocket Quake</td>
  </tr>
</table>
</div>

</details>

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
* [j92580498-max](https://github.com/j92580498-max/PocketHLE) for the original PocketHLE project and [PR #4](https://github.com/guizmox/PocketHLE/pull/4) covering installers, window activation, child processes, message queues and the C++ runtime.
* [Katamaran21](https://github.com/Katamaran21/PocketHLE-GTShell) for GTShell support and the initial WinCE implementation;
* Nekomo, OLego, TimofeyLednev, Benoît (FX-man), Jérôme (SoldatGG), Tim (Firefly), Marat, torrenia, raptor264, and FannyBaws.
* the PocketHLE-Reborn contributors and testers who provide legally obtained software, traces and compatibility reports.
