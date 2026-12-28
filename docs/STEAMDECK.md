# PocketHLE-Reborn — Steam Deck profile

## CI artifact and startup

1. In Desktop Mode, download `PocketHLE-Reborn-windows-x86_64.zip` from
   [Releases](https://github.com/guizmox/PocketHLE/releases) and extract it.
   Keep the extracted folder together.
2. In Steam, add `pockethle-gui.exe` as a non-Steam game. If you already
   have a shortcut, update its target to that executable.
3. In the shortcut's **Properties → Compatibility**, select **Proton** or
   **Proton Experimental**. In **General → Launch Options**, enter `--steam-deck`.
4. Choose a **Gamepad** layout in Steam Input and launch the shortcut.
   Once the library opens, [choose an import guide](https://github.com/guizmox/PocketHLE#install--import).

This selects `config-steamdeck.json` and the controller profile previously used
by the dedicated build. Both PC and Deck start in a normal, non-maximized window:
1280x800 physical pixels including borders, capped to a smaller monitor. DPI and
measured decorations determine its client dimensions. Saved fullscreen/viewport
state cannot override startup; fullscreen remains available through the UI. Under Wine/Proton, SDL uses the
existing XInput hints; no Proton version-name or controller-brand detection is
added. On native Linux the flag also selects the settings/controller profile,
but does not force the Windows XInput driver. Its updates use the Linux package.

SDL3 supplies button labels. The A/B/X/Y names below describe Deck markings;
external controller UI prompts use SDL's labels, or explicit positions if unknown.
No hardware identity is inferred from the executable's filename or a device name.

An explicit CLI display argument still wins: `0` means fullscreen and `1` means
windowed. For example:

```text
pockethle-gui.exe --steam-deck "Game name or ID" 1
```

## Controller reference

Deck A/B/X/Y markings correspond to SDL's South/East/West/North positions.
The [Desktop prompts](FRONTENDS.md#desktop-button-toolbar) use SDL3 labels or
position arrows. Saved guest assignments remain positional.

Use the shared [factory profiles](FRONTENDS.md#factory-input-profiles) for the
PocketPC/WinMobile and Gizmondo guest tables, and [host shortcuts](FRONTENDS.md#colors-physical-feedback-and-host-shortcuts)
for View/Menu tap/hold actions and reserved keys. Those tables are maintained in
one place rather than copied into a second Deck preset. View and Menu are the
small upper-left and upper-right buttons, not L1/R1. SteamOS may consume Guide or
Extra before PocketHLE-Reborn receives them.

The PocketPC/WinMobile right stick is fixed to the stylus; double-click R3 changes its mode.
See [stylus modes](FRONTENDS.md#pocketpcwinmobile-right-stick-stylus-modes) for click timing,
keyboard assignment, speed and per-game grid conflicts.

## Library and settings

The bottom bar shows the controls for the current menu. Use the D-pad or left
stick to navigate, **A** to open or confirm and **Y** to go back. In settings,
up/down selects a control and left/right adjusts sliders. Press A to open a
list, browse with up/down, then press A to accept or Y to cancel.

- **L1/R1** cycle through Gizmondo, PocketPC/WinMobile, Windows CE Images and Recordings.
- **L2/R2** move to the previous or next enabled toolbar button.
- **Y** returns from the toolbar to the page. **X** opens game search.
- On a game card, **A** launches and **B** opens the game menu. Y returns
  from a submenu. Removal starts on Cancel. Press down then A to remove, or Y to cancel.
- In the file browser, **L1** goes up one folder, **R1** changes
  zones and **B** refreshes.
- A on a text field opens the virtual keyboard. **B** switches symbols,
  Shift changes case, Apply accepts and Y cancels.

In [Colors startup](GIZMONDO.md#colors), select **Start** and press A to launch.
In PocketPC/WinMobile and Gizmondo sessions, Menu
cycles the [running application's filter](OPTIONS.md#presentation-filter).
During [texture capture](OPTIONS.md#capture-a-route), Menu opens the capture actions instead.

The runtime Deck profile uses config-steamdeck.json; standard desktop uses config.json.
The game catalogue and per-game data remain shared within the same library root. Old Deck factory-binding
migrations have been removed; saved settings are read without those rewrites.
Under Proton, the default Documents/PocketHLE-Reborn location may be inside the shortcut's
Windows prefix. Another shortcut/prefix can therefore resolve to another library.
An existing default Documents/PocketHLE folder is renamed on first use when the destination is absent.
For updates, keep the existing shortcut and back up the entire PocketHLE-Reborn library
outside the Proton prefix before replacing program files.

Open **Input**, then select **Keyboard** or **Controller** with up/down and A.
**Ctrl+Enter** on the keyboard page or **L3 + R3** on the controller page starts
**Assign an input…**. Release the launch combination, then capture the physical
input and select a guest command. Reset, short/long precedence, draft saving,
physical feedback and the complete workflow are maintained in
[the shared input-editor reference](FRONTENDS.md#visual-input-editor--desktop-and-android).

The [settings reference](OPTIONS.md) lists shared and Desktop-specific options.
L2/R2 skip disabled toolbar buttons. Finger scrolling and mouse/trackpad
selection retain the page offset. Controller navigation reveals its target. In [Compatibility](FRONTENDS.md#pocketpcwinmobile-compatibility), use the D-pad or
stick to navigate and A to choose a value, confirm or open game settings. See
[toolbar behavior](FRONTENDS.md#desktop-button-toolbar) and
[focus/dialog rules](FRONTENDS.md#desktop-focus-and-import-launch-settings-prompt).

## Physical keyboard host keys

F3–F12 are reserved for PocketHLE-Reborn, independent of guest VKs. The
[shared host-key table](FRONTENDS.md#colors-physical-feedback-and-host-shortcuts)
owns their actions and platform differences; keyboard defaults are in
[factory profiles](FRONTENDS.md#factory-input-profiles). F8 is shown on Library
and F12 remains available for fullscreen in the binding editor.

## Captures

A long Menu press toggles recording; release is not required to keep recording.
The flashing REC indicator is local UI, applied after game capture. In Recordings,
A opens a capture and X requests deletion. The confirmation defaults to Cancel.
Choose with up/down, confirm with A or cancel with Y. B shares where supported.
In the viewer, A enters fullscreen and Y leaves it. Press Y in windowed mode
to close playback. Left/right seeks five seconds in videos.

## Build

```text
cargo build --release --locked -p pocket-desktop
```

The Windows output is `target/release/pockethle-gui.exe` (or the configured Cargo
target directory). CI compiles it once and publishes the Windows archive for both PC and Deck.
Deck-profile updates under Proton select that same Windows archive.
The desktop and Android keep the same factory binding reference. Physical
Proton/controller behavior still requires device validation.
