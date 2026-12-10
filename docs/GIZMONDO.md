# Gizmondo guide

Import games, configure hardware and use GTShell or Colors. Unless stated
otherwise, these features are available on both Desktop and Android.
For option values, see [Gizmondo settings](OPTIONS.md#global-gizmondo-options);
for bindings and controller navigation, see [Controls](FRONTENDS.md).

- [Importing games](#imports-and-game-information)
- [VHD images](#vhd-card-images) and [encrypted executables](#encrypted-executables)
- [Hardware](#bluetooth) and [telephony](#telephony-pal1)
- [Game compatibility](#reported-game-compatibility)
- [GTShell](#gtshell-profiles)
- [Colors startup menu](#colors)

## Imports and game information

Import a game archive or executable through the library's **Import** action.
Keep the card's data files and directory structure with its executable.
Demo cards offer **Keep launcher** or **Separate games**. Separate games have
their own library entries, settings and saves.

Known card IDs supply catalogue names. You can rename entries without changing
their save locations. A BMP beside the executable can supply card artwork.
**Information** shows detected graphics and hardware use; dynamically loaded
features may not appear in this list.

### SD-card launchers

A Gizmondo ZIP prefers an ARM `Autorun.exe` at the archive root, followed
by one in a top-level folder. An explicitly selected executable takes
precedence. Launcher menu items come from the card's configuration.

Some launcher packs require system files. WinCE MM Revolution's single
menu item starts `Windows_CE.exe`, reads `LocknLoad.ini` and requests
`\Windows\explorer.exe`. The card pack does not supply Explorer. The
standalone Gizmondo profile has no system-image mount for that executable.
[Windows CE image import](WINDOWS-CE.md)

### GZGA collection ZIP imports

A ZIP containing runnable `GZGA######` directories can import several games at
once, including directories inside a wrapper folder. Each game receives its own
directory contents; files outside those game directories are not included.
For cards that depend on shared resources, keep the demo-card launcher layout.

A root `autorun.exe` plus `multiboot.hog` identifies a demo card and offers the
launcher/separate-games choice. Other ZIP layouts use ordinary single-game import.

### VHD card images

Import a Gizmondo SD-card dump directly from a **fixed `.vhd` image**. Supported
images contain a single FAT12, FAT16 or FAT32 partition, or an unpartitioned FAT
volume. Dynamic VHD, differencing VHD and VHDX are not supported.

PocketHLE-Reborn extracts the complete card into the library, keeping its folder
structure and launcher rather than splitting its games. A root `autorun.exe`
takes priority. The image filename supplies the initial library name.
You do not need to mount the image in the host OS; the source VHD is unchanged.

### Encrypted executables

Recognized encrypted Gizmondo EXEs are **decrypted automatically in memory when
loaded**, including games started by a card launcher. This works with VHD, ZIP
and executable imports on Desktop and Android. No separate decryption utility
or Windows helper is needed, and the imported files remain unchanged on disk.
A recognized but damaged encrypted executable produces a loading error.

### Updating an installed game

Reimporting an existing game asks for confirmation before replacing its installed
data. Saves, custom titles and game settings are retained. Cancelling abandons
the prepared import. Updating a card kept as a launcher does not split it.

## Saves and card data

SD-card writes are stored under `games/<id>/saves/sd-card/`; imported assets stay
unchanged. Standard games share the library's `flash/` directory for Flash Disk
saves. Recognized alternative builds use `games/<id>/saves/flash/` to avoid
sharing incompatible settings with another version. Reimports retain saves.
GTShell has its own [profile storage](#storage-and-adding-data) under `apps/<id>/`.

For emulator snapshots, see [Save/Restore Snapshot](FRONTENDS.md#experimental-snapshots).
Library **Backup / Restore** is a separate operation that transfers library data.

## Bluetooth

Enable **Bluetooth hardware (Classic / RFCOMM)** before launch and turn on the
host radio. Grant Android permissions and accept discoverability when hosting.
Pair through the OS if the connection requires it, then join from the other host.
Use two hosts rather than two instances sharing one radio.

Supported games use real host Bluetooth. Finding a host does not guarantee a
successful multiplayer connection; interoperability with physical Gizmondo
consoles is not guaranteed.

## GPS

Enable host/device GPS and grant location permission to supply real location
when the provider is available. Native host location is supported on Windows
and Android; Linux supports simulated fixes. Colors offers its own simulated
location choices in the [startup menu](#colors).

## Internet

Enable **GPRS/data** to let supported games use the host Internet connection,
including Wi-Fi or Ethernet. **Telephony (PAL1)** controls the SIM and radio status
visible to the guest. The two options work independently. Online features still
require an available compatible server. Colors provides its server setting in
the [startup menu](#colors).

## Camera

Enable **Camera hardware (CAM1)** and grant permission. Supported games request
the host camera themselves. Windows uses a webcam; Android prefers the rear
camera and follows screen orientation. Native camera availability differs by
host platform; enabling the option does not provide missing hardware.

## Controls, vibration and brightness

Keyboard and controller bindings are configurable; Android also provides touch
controls. See [default bindings and input setup](FRONTENDS.md#factory-input-profiles).
Vibration requires supported Android hardware or a rumble-capable host controller.

The Gizmondo Brightness button opens the game's own brightness control. Its
adjustment affects the emulated image rather than the physical screen's brightness.

## Reported game compatibility

See the [compatibility catalogue](COMPATIBILITY.md) for additional titles and
variants. The results below are maintainer-reported; hardware and online features
also depend on host permissions, connected devices and available services.

| Game / card | Status | Additional features |
| --- | --- | --- |
| Agaju — The Sacred Path of Treasure | OK | Camera |
| Alien Hominid | OK | — |
| Ball Busters | OK | — |
| Battlestations | OK | — |
| Carmageddon | OK | — |
| Catapult | OK | Camera, Bluetooth |
| Chicane | OK | Bluetooth |
| Classic Compendium | OK | — |
| Classic Compendium 2 | OK | — |
| Colors | OK | GPS, data, camera |
| Conflict: Vietnam | OK | — |
| Fathammer Classics | OK | — |
| FIFA Football 2005 | OK | — |
| Gizmondo Demonstrations / Demo Card | OK | — |
| Gizmondo Motocross 2005 | OK | — |
| Hit & Myth | OK | — |
| Kiosk Card | OK | — |
| Pocket Ping Pong 2005 | OK | — |
| Richard Burns Rally | OK | — |
| Sticky Balls | OK | — |
| Stuntcar Extreme | Runs with a visual issue reported | Blue artifacts behind some HUD text. Use internal resolution ×1 for now. | Bluetooth |
| Toy Golf | OK | — |
| Trailblazer | OK | — |
| Hockey Rage 2005 | OK | — |
| Interstellar Flames 2 | OK | — |
| Point of Destruction | OK | — |
| SSX 3 | OK | — |

## GTShell profiles

If you already have a prepared GTShell ZIP, select it in **Import**.
PocketHLE-Reborn identifies it as a **Gizmondo GTShell profile** and adds it to
the Gizmondo library. If GTShell closes after you choose a language on the
first launch, open the same entry again to continue with your saved choice.

### Make your own ZIP from prepared files

1. Create a working folder called `device`. Inside it, create `Flash Disk2`
   and extract the contents of `disk2.zip` there. Opening `Flash Disk2` should
   show `GTShell.exe` directly.
2. Put the prepared `mfcce400.dll` beside `GTShell.exe`. If you only have
   `krnl.bin`, use the [advanced ROM extraction guide](#getting-mfc-from-a-120012-fts-dump)
   to prepare this DLL.
3. Add the folders you need from the table below next to `Flash Disk2`.
   To reproduce the tested 1.2.0012 FTS profile, add `Windows` with the
   [28 listed files](#windows-files-for-the-120012-fts-profile).
4. Select `Flash Disk2` and the folders you added, then compress them together
   into one ZIP. In PocketHLE-Reborn, choose **Import** and select that ZIP.

| Folder in the ZIP | Contents |
| --- | --- |
| `Flash Disk2/` | Required. Keep the original contents of `disk2.zip`, including the ARM `GTShell.exe`, `ipworks5.dll`, `gpsActiveX.ocx`, skins and language files. Add the prepared ARM `mfcce400.dll` beside `GTShell.exe`. |
| `Flash Disk/` | Optional. Copy the directories and stock sounds from `disk1.zip`. |
| `Windows/` | Include the [identified Windows files](#windows-files-for-the-120012-fts-profile) to reproduce the tested 1.2.0012 FTS profile. The importer accepts profiles with this folder omitted. |
| `SD Card/` | Optional. Copy the card files and launcher here, or attach a separate card in the entry's settings. |

Use files from your Gizmondo dump. PocketHLE-Reborn detects
`Flash Disk2/GTShell.exe` at the ZIP root or inside a single enclosing folder.
Folder names are matched case-insensitively.

### Storage and adding data

Each profile has its own directory under `apps/<id>/`. The ZIP contents
are the read-only base under `extracted/`. Changes to the emulated filesystem
go into the profile's persistent `saves/` directory. Use **Add/Replace Data**
and select a volume to copy files into the same writable area.

| Guest volume | Writable area relative to the profile |
| --- | --- |
| `\Flash Disk\` | `saves/flash/` |
| `\Flash Disk2\` | `saves/flash2/` |
| `\Windows\` | `saves/windows/` |
| `\SD Card\` | `saves/cards/sd-card/` |

The profile keeps the Windows CE registry in `saves/registry.json` and
the emulated contacts database in `saves/cedb-contacts.json`. GTShell settings
such as `user.opt` live in `saves/flash2/`. If GTShell writes to the guest path
`\Flash Disk\MyGames`, the files appear under `saves/flash/MyGames/`.

Native DLL lookup searches beside the running application, then in
`\Windows\`. An explicit guest path searches
that location. Mounting the Windows volume makes its files available for
loading on demand. Reimport a ZIP with the same filename to replace the
read-only base while preserving the writable volumes and settings. Give a
ZIP a different filename to create another profile.

### Getting MFC from a 1.2.0012 FTS dump

This advanced procedure uses Python 3, Git and Windows CMD.

The tested 1.2.0012 FTS dump supplies the shell in `disk2.zip` and the MFC
module in the XIP ROM `krnl.bin`. Put the extracted MFC DLL in `Flash Disk2`
beside `GTShell.exe`.

For this ROM, `ECEC` is at file offset `0x40`, the ROM base is `0x8C400000`,
and the ROMHDR file offset is `0x13B3490`. Set the offset at `0x48` in a
scratch copy before extraction. Use an XIP extractor that emits ARM PE DLLs.
The following CMD example uses Git and a pinned revision of
[`extract-wince-rom`](https://github.com/gweslab/extract-wince-rom/tree/4d03004fb2c9642afac657583746d747eadd1121).
Put the dump's `krnl.bin` in `device` first.

```cmd
git clone https://github.com/gweslab/extract-wince-rom.git ..\extract-wince-rom
git -C ..\extract-wince-rom checkout 4d03004fb2c9642afac657583746d747eadd1121
git -C ..\extract-wince-rom config submodule.wince_decompr.url https://github.com/KodaSec/wince-decompr.git
git -C ..\extract-wince-rom submodule update --init
py -3 -c "from pathlib import Path; p=bytearray(Path('device/krnl.bin').read_bytes()); assert p[0x40:0x4c] == bytes.fromhex('4543454390347b8dffffffff'); p[0x48:0x4c]=(0x13B3490).to_bytes(4,'little'); Path('device/krnl-xip.nb0').write_bytes(p)"
py -3 ..\extract-wince-rom\extract_wince_rom.py --fs=raw --sections=no -o device\rom device\krnl-xip.nb0
```

The raw PE leaves MFC's writable data at RVA `0x5A000`. The guest code uses
the ROM's actual RAM address, `0x01F5E000`. Give the section the corresponding
wrapping RVA, `0xFE74E000` relative to the DLL base `0x03810000`, and update
the IAT and PE references into that section. Save the following as
`prepare-gtshell-mfc.py` and run it from the checkout with
`py -3 prepare-gtshell-mfc.py`. The hash check restricts the file offsets to
the exact extraction they were verified against.

```python
from hashlib import sha256
from pathlib import Path
from struct import pack_into, unpack_from

dll = bytearray(Path("device/rom/fs/Windows/mfcce400.dll").read_bytes())
if sha256(dll).hexdigest() != "362c78215e63679b27f1627757031067e244cb448700dc970b8d8df3b9e24f5c":
    raise SystemExit("Unexpected MFC extraction. Use the specified ROM and extractor revision.")

# IAT directory, section RVA, import thunks and exported data RVAs.
data_rva_fields = (
    0x118, 0x194, 0x53450, 0x53464, 0x539B8, 0x539C4, 0x539E0, 0x53B58,
    0x562C4, 0x562CC, 0x562D0, 0x562F0, 0x562F4, 0x56364, 0x56368,
    0x563A0, 0x563B4, 0x56438, 0x56440, 0x56444, 0x56448, 0x5644C,
)
for offset in data_rva_fields:
    (old_rva,) = unpack_from("<I", dll, offset)
    pack_into("<I", dll, offset, old_rva - 0x5A000 + 0xFE74E000)

Path("device/Flash Disk2/mfcce400.dll").write_bytes(dll)
```

### Windows files for the 1.2.0012 FTS profile

Create `device/Windows/` next to `device/Flash Disk2/` and copy the following
files from `device/rom/fs/Windows/`. For `mfcce400.dll`, use the prepared copy
from `device/Flash Disk2/` in both folders. These are the 28 Windows binaries
included in the tested import ZIP.

| How the files were identified | Files to put in `Windows/` |
| --- | --- |
| PE imports of the `disk2` executables, DLLs and GPS control, including transitive dependencies | `btdrt.dll`, `commctrl.dll`, `coredll.dll`, `mfcce400.dll`, `ole32.dll`, `oleaut32.dll`, `olece400.dll`, `pmsevent.dll`, `pmsmessaging.dll`, `pmsphone.dll`, `pmsphoneconfig.dll`, `pmssecurity.dll`, `PMSSimToolkit.dll`, `pmsutility.dll`, `shlwapi.dll`, `wininet.dll`, `winsock.dll`, `ws2.dll` |
| Additional filenames referenced by the `disk2` binaries and found in the ROM | `backup.exe`, `commdlg.dll`, `gfsdk.dll`, `gprstsp.dll`, `inetcpl.cpl`, `iphlpapi.dll`, `libgles_cm.dll`, `nvddi.dll`, `phonetsp.dll`, `sdlaunch.dll` |

Select the prepared volume folders together, create a ZIP and choose
**Import** in PocketHLE-Reborn. The headless test reached the main menu
after the initial language selection. PocketHLE loads the supplied PMS DLLs
and provides the uPhone device layer they use to initialize telephony.

**Optional native DAL.** PocketHLE provides a built-in fallback for
`dalgzmdo.dll`. To test the original device layer, copy `dalgzmdo.dll`
from the dump's Windows filesystem to `Windows/dalgzmdo.dll` before
creating the ZIP. PocketHLE uses that native file when present. The
Gizmondo profile supplies the firmware's default `DeviceDll` registry
value and respects a saved device-specific value.

`mfcce400i.dll`, `tcpcfg.dll` and `wsock32.dll` are referenced by name and
absent from this dump. The trace recorded an unsuccessful load of
`\Windows\mfcce400i.dll`.

### Telephony (PAL1)

Open **Settings → Gizmondo options → Telephony (PAL1)** before launching
GTShell. The option is off by default. GTShell starts in **Flight Mode** when
the option is off, the host radio is off at launch, or the frontend cannot
access a cellular modem. With telephony on and a reported missing SIM,
GTShell displays its stock **NO SIM!** screen.

| Frontend | Cellular status source |
| --- | --- |
| Android | The default cellular subscription. Allow the requested phone and location permissions. Signal level is available from Android 9 on devices that report it. |
| Windows | Windows Mobile Broadband and a supported WWAN device. |
| Linux | A modem exposed by ModemManager on the system bus, with `busctl` installed. |

PAL1 exposes SIM readiness, network registration, the current operator and
signal, and the cellular data connection. `GetGPRSConnectStatus` reports the
host's cellular data state. The separate **GPRS/data** setting allows guest
Internet access. Available measurements depend on the modem and host. PIN
facility status is read-only and returns an unsupported result when the
frontend cannot read it. GTShell displays the operator and signal using its
own network label and signal bars. Use the same import ZIP and DAL setup
as above.

GTShell's radio controls affect its guest radio. Host airplane mode is read
at launch and an off radio is reflected in subsequent PAL1 queries. When
returning from an offline launch, restart GTShell to pick up the current
startup mode. SMS, USSD and changing the physical SIM PIN are outside these
radio controls.

**Information → Hardware → Telephony** shows whether the executable
contains references to Gizmondo telephony (PAL1 or PMS) or Windows CE SIM and
radio APIs. Open **Technical details / detection evidence** for the exact
references. Calls resolved at run time or by ordinal can escape static detection.

### Bluetooth file transfer

Enable Bluetooth on both hosts before launching GTShell. On the receiver, open
**Bluetooth → Receive files**. On the sender, select an image, choose
**Send → Bluetooth**, select the receiving host and accept the transfer there.
Follow the host permissions, discoverability and pairing steps above.
Received images appear in the gallery or `MyPictures` on the profile's Flash Disk.

## Colors

### Startup menu

Retail Colors cards (`GZGA200015` and `GZGA270015`) show **Colors startup** before
launch on Desktop and Android. Demo/alternative cards launch directly and do
not receive these overrides.

| Choice | Effect |
| --- | --- |
| Language | Choose among the languages present on your card. No translations are bundled. The previous selection is remembered. |
| Fake GPS | Disabled initially at each launch. Enable to use a point near the Eiffel Tower or manual latitude/longitude instead of real GPS. |
| Near Eiffel Tower | Selects a simulated point within 800 m for this launch. |
| Manual coordinates | Enter latitude −90..90 and longitude −180..180. Coordinates and the chosen mode are remembered. |
| Fill GPS | Android only: fills the draft coordinates from the device location. Does not enable Fake GPS automatically. |
| Colors multiplayer server | Uses the remembered server address; blank restores the default replacement server. |
| Unlock Turf Wars + Tag Editor | Explicitly unlocks these features while preserving missions, money and other save data. Does not run automatically. On Steam Deck, X invokes this action. |

**Start** saves the choices and launches; **Cancel** discards draft changes.
Simulated GPS does not require host location access. For real GPS, leave Fake GPS
disabled and enable the host/device GPS service.

With **Fake GPS → Near Eiffel Tower** selected, the Geofence button chooses a
new point within 800 m. Its default Desktop key is **4**. Manual coordinates and
real GPS keep the normal Geofence behavior.

The unlock action backs up a changed configuration as `config.cfg-before-turf-*.bak`.
It does not create a missing save or add money. Solo and online balances remain
separate; online play requires a compatible server.
