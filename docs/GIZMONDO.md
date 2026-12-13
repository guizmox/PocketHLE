# Gizmondo guide

Import games, configure hardware and use GTShell or Colors. Unless stated
otherwise, these features are available on both Desktop and Android.
For option values, see [Gizmondo settings](OPTIONS.md#global-gizmondo-options);
for bindings and controller navigation, see [Controls](FRONTENDS.md).

- [Importing games](#imports-and-game-information)
- [Collections and demo cards](#collections-and-demo-cards)
- [Encrypted executables](#encrypted-executables)
- [Hardware](#bluetooth) and [telephony](#telephony-pal1)
- [Game compatibility](#reported-game-compatibility)
- [GTShell](#gtshell-profiles)
- [Colors startup menu](#colors)

## Imports and game information

1. Keep the executable and its data files together in their original folders.
2. In the library, choose **Import** and select the game archive or executable.
3. Confirm or edit the suggested name, then open the game in the Gizmondo library.

Known card IDs supply catalogue names. You can rename entries without changing
their save locations. A BMP beside the executable can supply card artwork.
**Information** shows detected graphics and hardware use; dynamically loaded
features may not appear in this list.

### Collections and demo cards

Choose **Import** in the library and select the entire ZIP or VHD file.
You can leave the ZIP compressed and the VHD unmounted.

| What you have | What to expect |
| --- | --- |
| Collection ZIP | Each playable `GZGA######` folder becomes a separate game. A single enclosing folder is fine. Only files inside each game folder are copied. |
| Demo card ZIP with `autorun.exe` and `multiboot.hog` at the root | Choose **Keep launcher** for the original card menu and shared files. Choose **Separate games** for individual library entries, settings and saves. |
| Fixed VHD image | PocketHLE imports the whole card as one entry and keeps its launcher. The suggested name comes from the image filename. The original image stays unchanged. |

If games share files, choose **Keep launcher** when prompted. Other ZIP
layouts follow the single-game import process.

A VHD must contain one FAT12, FAT16 or FAT32 partition, or an unpartitioned
FAT volume. Dynamic VHD, differencing VHD and VHDX are unsupported.

### SD-card launchers

A Gizmondo ZIP prefers an ARM `Autorun.exe` at the archive root, followed
by one in a top-level folder. An explicitly selected executable takes
precedence. Launcher menu items come from the card's configuration.

Some launcher packs require system files. WinCE MM Revolution's single
menu item starts `Windows_CE.exe`, reads `LocknLoad.ini` and requests
`\Windows\explorer.exe`. The card pack does not supply Explorer. The
standalone Gizmondo profile has no system-image mount for that executable.
[Windows CE image import](WINDOWS-CE.md)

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
In GTShell, press the Volume or Brightness piano button, then press Left or
Right while the dial is open.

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

1. If you have a GTShell ZIP, keep it compressed. If you have files from
   a console dump, prepare the ZIP using the steps below.
2. Choose **Import** and select the ZIP. Check that PocketHLE identifies
   it as a **Gizmondo GTShell profile**, then confirm the name.
3. Open GTShell in the Gizmondo library and choose a language. If GTShell
   closes, open the same entry again to continue with your saved choice.

### Make your own ZIP from prepared files

1. Create a working folder called `device`. Inside it, create `Flash Disk2`
   and extract the contents of `disk2.zip` there. Opening `Flash Disk2` should
   show `GTShell.exe` directly.
2. Put the prepared `mfcce400.dll` beside `GTShell.exe`. If you only have
   `krnl.bin`, use the [advanced ROM extraction guide](#getting-mfc-from-a-120012-fts-dump)
   to prepare this DLL.
3. Create a `Windows` folder next to `Flash Disk2`. Copy the
   [Windows files for your profile](#windows-files-to-copy) from the same
   Gizmondo ROM.
4. Select `Flash Disk2` and the folders you added, then compress them together
   into one ZIP. Choose **Import** in the library and select the ZIP.

| Folder in the ZIP | Contents |
| --- | --- |
| `Flash Disk2/` | Required. Keep the original contents of `disk2.zip`, including the ARM `GTShell.exe`, `ipworks5.dll`, `gpsActiveX.ocx`, skins and language files. Add the prepared ARM `mfcce400.dll` beside `GTShell.exe`. |
| `Flash Disk/` | Optional. Copy the directories and stock sounds from `disk1.zip`. |
| `Windows/` | Include the [Windows files for your profile](#windows-files-to-copy). |
| `SD Card/` | Optional. Copy the card files and launcher here, or attach a separate card in the entry's settings. |

Use files from your Gizmondo dump. PocketHLE-Reborn detects
`Flash Disk2/GTShell.exe` at the ZIP root or inside a single enclosing folder.
Folder names are matched case-insensitively.

#### Windows files to copy

| Purpose | Files to put in `Windows/` |
| --- | --- |
| GTShell startup | The original `dalgzmdo.dll` and the Windows binaries required by your GTShell build. For 1.2.0012 FTS, use the [complete Windows file list](#windows-files-for-the-120012-fts-profile). GTShell loads the DAL even when Telephony is off. |
| Native Windows CE desktop and launcher | `explorer.exe`, `ceshell.dll`, `shcore.dll` and `launcher.exe`. Explorer also uses `coredll.dll`, `commctrl.dll`, `ole32.dll` and `oleaut32.dll` from the profile. |
| Windows CE Control Panel | `control.exe`, `ctlpnl.exe` and `cplmain.cpl` from the same dump if the desktop installation does not already supply them. |
| GPS & Web Services | The [browser DLLs and registry hive](#gps--web-services) from the same ROM. |

Use **Add/Replace Data → Windows** to add files to an existing profile.
PocketHLE exposes the imported `extracted/Windows/` files and the writable
`saves/windows/` files through the same guest volume, `\Windows\`. The
writable copy takes precedence.
The taskbar battery shortcut uses the native `power.cpl` when present.
Otherwise PocketHLE supplies a Power page showing the available battery and
external power status.

**Start → Programs** uses the Programs folder defined by the device registry.
The original Gizmondo firmware uses `\Windows\Programs`, backed by the
profile's `saves/windows/Programs/` directory.

When a native desktop starts eCursor, use the Gizmondo D-pad or the mapped
arrow keys to move its pointer. Press Gizmondo **Play** (guest **Enter**) for
a left click or **Forward** (guest **Space**) for a right click. The standard
desktop pointer capture rules also apply to clicks sent by the utility.

If the desktop starts GizBoard, toggle its keyboard with **Stop + Geofence**
(guest **Ctrl + F4**). Keep the app you want to type in focused. Use the
D-pad to select a character and **Play** to enter it.

### Storage and adding data

Each profile has its own directory under `apps/<id>/`. The ZIP contents
are the read-only base under `extracted/`. Changes to the emulated filesystem
go into the profile's persistent `saves/` directory. Use **Add/Replace Data**
and select a volume to copy files into the same writable area.

When files conflict, **Merge** overwrites the listed conflicts and retains
unrelated files. **Clear folder and import** first removes the contents of
the selected writable folder. Files in the read-only profile image remain
available. **Cancel** discards the staged import.

| Guest volume | Writable area relative to the profile |
| --- | --- |
| `\Flash Disk\` | `saves/flash/` |
| `\Flash Disk2\` | `saves/flash2/` |
| `\Windows\` | `saves/windows/` |
| `\SD Card\` | `saves/cards/sd-card/` |

The emulated **Flash Disk** has a 32 MiB quota for files in `saves/flash/`.
Wallpapers, ringtones and SmartAdds saved to **Device** share that space.
The SmartAdds download cache in `saves/flash2/smartAdds/` uses a different
volume. **Save Smart Add → SD Card** writes to the card's `MySmartAdds` folder.
If a save fails, **Log verbosity 2** records the requested volume's free space
and WinCE errors from `CreateFileW`, `WriteFile` and `CopyFileW`. On desktop,
the library directory contains `pockethle-gui.log`.

For cards with an `autorun.exe` launcher, keep it at the root of the
**SD Card** volume alongside the card's original folders and configuration.
GTShell's **Games** entry opens that launcher.

On Desktop and Android, select **Import SD Card (ZIP or VHD image)…** in the GTShell launch
dialog to install a ZIP or a fixed FAT VHD. After confirmation, PocketHLE
extracts the card into `saves/cards/sd-card/` and uses that directory as
the entire card for this profile. A ZIP can wrap an `autorun.exe` or
`application.exe` in a single folder. Importing another card replaces the
contents of that directory, including saves made on the previous card.

**Applications → Run Application** opens `application.exe` from the root of
the **SD Card** volume. GTShell disables this command when that file is absent.
For the profile's internal card, put the ARM Windows CE executable and its
companion files in `saves/cards/sd-card/`. Keep the expected filename
`application.exe`.

**Movies** scans `\Flash Disk\MyMovies` and the SD card. To add a personal
WMV to internal storage, put it in `saves/flash/MyMovies/`. Saved SmartAdds
belong to **Smart Adds** and use `saves/flash/mySmartAdds/`.

The profile keeps the Windows CE registry in `saves/registry.json` and
the emulated contacts database in `saves/cedb-contacts.json`. GTShell settings
such as `user.opt` live in `saves/flash2/`. GTShell and games launched from
its SD card share the same internal storage. Files written to
`\Flash Disk\MyGames` appear under `saves/flash/MyGames/`. They stay with the
GTShell profile when you import a different card.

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
from `device/Flash Disk2/` in both folders. The tested native DAL profile uses
these 29 Windows binaries.

| How the files were identified | Files to put in `Windows/` |
| --- | --- |
| PE imports of the `disk2` executables, DLLs and GPS control, including transitive dependencies | `btdrt.dll`, `commctrl.dll`, `coredll.dll`, `mfcce400.dll`, `ole32.dll`, `oleaut32.dll`, `olece400.dll`, `pmsevent.dll`, `pmsmessaging.dll`, `pmsphone.dll`, `pmsphoneconfig.dll`, `pmssecurity.dll`, `PMSSimToolkit.dll`, `pmsutility.dll`, `shlwapi.dll`, `wininet.dll`, `winsock.dll`, `ws2.dll` |
| uPhone device layer loaded by PMS at run time | `dalgzmdo.dll` |
| Additional filenames referenced by the `disk2` binaries and found in the ROM | `backup.exe`, `commdlg.dll`, `gfsdk.dll`, `gprstsp.dll`, `inetcpl.cpl`, `iphlpapi.dll`, `libgles_cm.dll`, `nvddi.dll`, `phonetsp.dll`, `sdlaunch.dll` |

Select the prepared volume folders together, create a ZIP and choose
**Import** in PocketHLE-Reborn. The headless test reached the main menu
after the initial language selection. PMS loads the original Gizmondo
`dalgzmdo.dll`. PocketHLE supplies the PAL1 radio interface used by the
firmware libraries.

For an existing profile, add the DLL to the **Windows** volume using
**Add/Replace Data**, or reimport a ZIP with the same filename and the
DLL at `Windows/dalgzmdo.dll`. Both procedures preserve the profile's saved
data. Restart GTShell after adding it. Create a new emulator snapshot
after updating PocketHLE, since earlier GTShell snapshots use an older
phone device layer configuration.

`mfcce400i.dll`, `tcpcfg.dll` and `wsock32.dll` are referenced by name and
absent from this dump. The trace recorded an unsuccessful load of
`\Windows\mfcce400i.dll`.

PocketHLE reads the version from `GTShell.exe` and uses it in the library
title, for example **GTShell - 1.3.0015** or **GTShell - 0.095 RC5**.
If the executable has no readable version, it appears as **GTShell**.
Reimporting refreshes the generated name and keeps a title you set manually.

### GPS & Web Services

The GTShell main menu uses a smaller set of Windows DLLs than its native
browser. To use **GPS & Web → GPS & Web Services** with the 1.2.0012 FTS
profile, add these eight DLLs from the same
[XIP extraction](#getting-mfc-from-a-120012-fts-dump) to the profile's
**Windows** volume.

- `shdocvw.dll`, `mshtml.dll` and `urlmon.dll`
- `IECEExt.dll`, `msls31.dll`, `mlang.dll`, `shdoclc.dll` and `jscript.dll`

Copy `default.hv` from the extraction's `Registry/` folder to the same
**Windows** volume. PocketHLE imports the browser settings that the profile
does not already have. Keep the DLLs in the format emitted by the raw
extractor. They use the original ROM addresses.

For an existing profile, use **Add/Replace Data** and choose **Windows**.
For a new import, put all nine files in the ZIP's `Windows/` folder
alongside the [base files](#windows-files-for-the-120012-fts-profile).
With the directories from the extraction example, these Windows CMD
commands prepare those additions.

```cmd
for %F in (shdocvw.dll mshtml.dll urlmon.dll IECEExt.dll msls31.dll mlang.dll shdoclc.dll jscript.dll) do copy "device\rom\fs\Windows\%F" "device\Windows\"
copy "device\rom\Registry\default.hv" "device\Windows\"
```

Start the profile from the library so PocketHLE can reserve the ROM address
ranges before launching GTShell. Enable **GPRS/data** in **Gizmondo Options**
and use **SIM Emulation** if there is no host modem. Enter the MyGiz
origin in **Server origin**. Opening **GPS & Web Services** requests
`/terminal.jsp`.
To leave **Web Services** and return to GTShell, hold **Shift** (the Gizmondo
left shoulder button), tap **Stop / Back** (■), and keep Shift held until
the menu returns. With the default bindings, use **A + Up Arrow** on desktop,
or **L2 + North** on a controller. On Android's touch overlay, hold **L**
and tap **■**. The page's **Back to MyGiz** link returns to the portal home.

WinINet asks for confirmation when navigation crosses between an HTTP and an
HTTPS origin. The check uses the effective server after routing, so links
within a single configured HTTPS MyGiz origin stay in the same security zone.

In **MyGiz → Wallpapers**, scroll to **Download** under the preview. GTShell
1.2.0012 routes downloads by the extension in the link. A new JPEG goes
directly into the profile's writable Flash Disk without opening the Windows CE
file picker. If the file already exists in the imported data or the profile's
saves, confirm the replacement in GTShell. The new copy goes into the writable
Flash Disk. GTShell displays **Transfer successful** when the write completes.

| File extension | Destination |
| --- | --- |
| `.jpg` | `\Flash Disk\MyPictures\Wallpapers\` (`saves/flash/MyPictures/Wallpapers/` inside the profile) |
| `.wma`, `.mp3`, `.wav`, `.mid` | `\Flash Disk\MyTones\` |
| `.wmv`, `.mpg`, `.mp4`, `.avi` | Root of `\SD Card\` |
| Other extensions, such as `.zip` or `.cab` | The Windows CE browser handles the link. Depending on the HTTP response, it can open the content or offer a **File Download** dialog. |

When the Windows CE **Save** dialog opens, you can choose a writable
destination, including an attached SD card. The dialog keeps the filename
as you navigate.

On the MyGiz server, use an extensionless action URL for a wallpaper vote,
for example `/mygiz/downloads/like/wallpapers/WP_hotgrid_V2`.
GTShell interprets a form action ending in `.jpg` as a wallpaper download.

### GTShell launch options

Opening an imported GTShell profile shows its options before launch. PocketHLE
saves the settings with that profile. On desktop and Android, use the D-pad or
left stick to move between controls, left and right to adjust signal quality,
the bottom face button to activate the focused control and the right face
button to go back.

| Option | What to enter |
| --- | --- |
| **SIM Emulation** | Enable to use a virtual unlocked SIM with a simulated operator and signal. The default operator is **PocketHLE-Telecom** and signal quality starts at **50%**. Adjust both in the same dialog. The data indicator follows **GPRS/data**. |
| **Server origin** | The default is the VPS used for Colors. Enter an HTTPS origin such as `https://my-server.example` to replace it. To use the original addresses, turn off both MyGiz options and clear the field. |
| **Send registration to this server** | On for new profiles. Profiles saved before this option was introduced keep it off until enabled. PocketHLE forwards the wizard's encoded registration packet to the configured HTTPS or local loopback server. |
| **Enable SmartAdds** | On by default. Launch once to choose a language if the profile is new. SmartAdds uses **GPRS/data** and the configured server’s catalogue. |
| **Import contacts** | On Android, use **Import contacts from this device** and allow Contacts access when prompted. On Android and desktop you can also select a UTF-8 vCard with names and phone numbers. |
| **Import up to 100 SMS** | Select an SMS Backup & Restore XML export on Android or desktop. The import selects the 100 newest received and sent SMS and adds them to GTShell's Inbox and Sent folders. The Messaging counter shows unread SMS. Reimport the same XML to repair the read status of messages written by an older PocketHLE build. |
| **Import SD Card (ZIP or VHD image)…** | Select a ZIP or fixed FAT VHD. Confirm replacement before the import removes any existing files or saves on the card. |

With **SIM Emulation** enabled, you can edit the SIM number in the launch
dialog. Enter up to 14 characters, including an optional leading `+`.
The default is `+12025550101`. PocketHLE keeps the simulated IMSI in the
profile settings, with a default of `001010000000001`.

To use a real SIM, enable **Telephony (PAL1)** in **Gizmondo Options** and turn
off **SIM Emulation** in the launch dialog. Turning on PAL1 makes host radio
the default for profiles without a saved choice. Host radio uses the profile's
virtual IMEI. GTShell leaves the host SIM's IMSI and phone number blank.

GTShell retains the local registration status in `user.opt`. Profiles created
with previous versions also retain any saved registration bypass setting.

Imports add records to this profile's writable data. Reimporting the same
source skips duplicates. GTShell stores contacts in its WinCE Contacts
Database and messages under `Flash Disk/MyMessages`. On Android, the system
file picker grants access to the selected file. SMS import uses this picker
without access to the device’s SMS history. PocketHLE imports each file
up to a size of 8 MiB.

A snapshot taken while the Contacts Database is open can restore its earlier
contact list. Launch GTShell from the library after importing to see the new data,
then capture a new snapshot. An outbound SMS must finish or be cancelled before you can capture
a snapshot.
[Snapshot behavior](SNAPSHOT-WINCE-FORMAT.md#gtshell-radio-and-data)

The server override matches requests to `mygiz.gizmondo.com` and
`www.gt400.com/smartAdds/`. It substitutes the origin and retains the
request path and query. The server must implement the original endpoints
for these services to work.

### SmartAdds and profile identity

The **Smart Adds** menu lists saved clips. Leave GTShell on its home screen
to fetch the catalogue. If the catalogue has arrived but the clip is missing,
restart the profile and check `saves/flash2/smartAdds/`. Once the clip is
available, select **Movies** and press **Play** to open **Play Smart Add**.
After playback, use **Save Smart Add → Device** or **SD Card**.
Saving a clip keeps a copy in **Smart Adds**. If the same clip appears again
in the active catalogue, GTShell can offer **Play Smart Add** at startup even
when the saved copy is present. Check the catalogue served to that terminal
when investigating repeat offers.

For private catalogues, use media URLs ending in `/<id>.wmv`. The last URL
segment becomes the local filename, so a query string would add a `?` that
Windows filenames cannot contain. Use the catalogue's `terminalId` for
per-device delivery. Entries with empty `coupon` and `link` attributes
still support saving the video. The separate MyGiz server README covers
catalogue setup and feedback.

PocketHLE generates and saves a 15-digit virtual IMEI for each GTShell
profile. GTShell shows it under **Settings → Device info → Terminal ID**
in simulated and host radio modes. The native registration packet stores the
numeric IMEI in eight little-endian bytes. MyGiz displays those bytes as the
hexadecimal **Device ID**. PocketHLE uses exactly that same string as the
**TerminalID** in SmartAdds catalogue and feedback requests to the configured
private server. GTShell batches feedback with its catalogue refresh. It can
write `TerminalID="0"` into the local `sa_feedback.xml`. To verify delivery
and identity, check the feedback POST to `/smartAdds/SAScheduleDownload` on
the server.

The virtual IMEI survives relaunches, updates and library backups. Start an
upgraded profile from the library to apply its saved identity. Point any
campaign that used a separately generated numeric TerminalID at the Device
ID shown in MyGiz. A registration made with the profile's current IMEI can
be reused.

### Telephony (PAL1)

Enable **Settings → Gizmondo options → Telephony (PAL1)** to use physical
telephony. **SIM Emulation** takes precedence for the selected GTShell
profile when enabled in its launch options. With both off, GTShell starts
in **Flight Mode**. A reported missing SIM in host mode can produce the
stock **NO SIM!** screen. The original registration wizard can appear when
a new profile first detects a network.

| Frontend | Cellular status source |
| --- | --- |
| Android | The default cellular subscription. Allow the requested phone and location permissions. Signal level is available from Android 9 on devices that report it. |
| Windows | Windows Mobile Broadband and a supported WWAN device. |
| Linux | A modem exposed by ModemManager on the system bus, with `busctl` installed. |

PAL1 exposes SIM readiness, network registration, the operator, signal and
cellular data status. The **GPRS/data** setting controls guest Internet
access separately. With a ready SIM and Flight Mode off, **GPS & Web Services**
and **SmartAdds** can use the host Internet connection over Wi-Fi, Ethernet
or mobile data. Android can carry the connection over Wi-Fi with mobile
data turned off. PIN facility status is read-only. Use the same import ZIP
and native DAL setup as above.

PAL1 supports both radio power-up completion requests, including
`0x80000031` used by the native DAL in some Flight Mode transitions.
`AT+CGMM` and `AT+CGMR` expose the virtual modem's model and revision.
Host mode can report model and revision from Linux ModemManager and the
radio firmware revision on Android, when those values are available.

`AT+CNMI?` reports that live SMS reception notifications are disabled.
The virtual SIM has empty SMS storage and no SIM Toolkit applet, so those
requests return an empty-service result promptly. Messages imported into
GTShell stay in its local inbox and are managed there.

While GTShell is running, press the Gizmondo **Power** button (Desktop default
key **5**) and choose **Flight mode on** or **Flight mode off**. This changes
the guest radio for the current session. Allow about five seconds for the
original firmware to bring the configured host or simulated radio back.

When GTShell enables **Power off** in that menu, confirming it closes the
current PocketHLE session and returns to the library.

#### Send a real SMS

Compose the message and choose its recipient in GTShell. Choose **Send**
and confirm the number and text in PocketHLE's dialog. PocketHLE closes the
dialog and submits the message in the background. After the host reports
success, PocketHLE signals the original PAL1 submission event so GTShell can
display its confirmation and save the message in **Sent**. Cancelling dismisses
the prompt without submitting. The confirmation reflects submission to the
modem, and delivery to the recipient is a separate event.

- Android sends using the default SMS subscription, with PocketHLE's
  **Send SMS** permission granted and an SMS-capable SIM in service. If
  sending fails after confirmation, `adb logcat -d -s PocketHLE-SMS` shows
  whether Android refused the request, returned a send error code, or failed
  to return a result within 60 seconds. The log omits the recipient and text.
- Linux sends using the selected modem's ModemManager Messaging interface
  and system D-Bus permissions.
- Windows requires a compatible SMS-capable WWAN device and privileged
  access to the Windows SMS API. The adapter can deny access to PocketHLE.

Simulated radio rejects ordinary SMS immediately. Sending a real SMS requires
an available host modem and Flight Mode turned off. Sending does not change
the physical SIM PIN or execute USSD.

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
