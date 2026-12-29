# How PocketHLE-Reborn stores data

Paths below start at the [library root](../README-DETAILED.md#library).
PocketHLE-Reborn creates files and folders as needed.

## Library root

| Path | Contents |
| --- | --- |
| `library.json` | Catalogue of installed games, shells and images, including launch settings for each entry. |
| `config.json`, `config-steamdeck.json` | Launcher preferences for the standard and Steam Deck profiles. Both use the same catalogue. |
| `profiles/cpu/`, `profiles/gpu/`, `profiles/devices/` | Shared [hardware profiles](HW_PROFILES.md) in TOML. Games store the selected device ID. |
| `games/<id>/` | One standalone Pocket PC, Windows Mobile or Gizmondo game. |
| `apps/<id>/` | One [GTShell profile](GIZMONDO.md#storage-and-adding-data). |
| `winceos/<id>/` | One [Windows CE device](WINDOWS-CE.md#files-and-isolation). |
| `.pockethle-intel2700g/` | Read-only fallback for launchers that check for `\Windows\wmv9decoder2700G.dll`. Only the Intel profile mounts it. Installed files take precedence. |
| `object-store-pocketpc/`, `registry-pocketpc.json` | Device root and registry shared by native Pocket PC and Windows Mobile games. |
| `flash/`, `registry-gizmondo.json` | Flash Disk and registry shared by standalone Gizmondo games. Some alternative builds use a private `saves/flash/`. |
| `shaders/` | Shared [display effects and game-specific graphics packs](OPTIONS.md#shaders). Presets own pass copies under `.sources/`. [Complete packs](OPTIONS.md#complete-packs) install their two components here. Packs store [replacement PNGs](OPTIONS.md#texture-replacement) beside their pack in `<name>.phgfx.textures/`. |
| `screenshots/`, `recordings/` | Desktop captures and videos. |

Older builds placed a text marker in `object-store-pocketpc/Windows/wmv9decoder2700G.dll`.
If other profiles still detect the accelerator, close PocketHLE and move this
file outside the library **only** if its entire content is the line
`PocketHLE hardware-presence marker. Not an executable codec.` Keep real DLLs in place.

## Inside each entry

| Path | Contents |
| --- | --- |
| `game.json` | Local copy of this entry's catalogue record, including the shader choice and parameter overrides. |
| `extracted/` | Installed files. A retained installer such as `source.cab` sits alongside this folder. |
| `saves/` | Persistent changes, including game progress, settings and files written by applications. |
| `snapshots/snapshot-01.bin` | Saved [emulation session](SNAPSHOTS.md). |
| `sync/` | Host [ActSync](FRONTENDS.md#local-actsync) records, partnership and sync history for this GTShell profile or CE image. |

Each GTShell profile or CE image has its own `saves/registry.json` and
`saves/cedb-contacts.json`. Applications running on that device share them.
On Android, **Receive Files** and **Export library** save to the location
chosen in the system picker, separate from the profile’s internal `sync/` data.

Catalogue updates wait for `.pockethle-catalogue.lock`. ActSync reports
a busy library if another operation holds that profile's `sync.lock`.
Both files remain on disk after the lock is released.

## How guest paths map to files

The virtual filesystem (VFS) checks the most specific folder first. At the
same mount point, writable files take priority over installed files.

- **PocketPC/WinMobile** uses `saves/` for the game's save path, usually its install
  folder. **My Documents** imports go to `saves/my-documents/`, or directly
  to `saves/` when the save path is already `\My Documents`.
- **Standalone Gizmondo** keeps SD card changes and documents private to the game.
- **GTShell** stores changes by volume. **Windows CE** uses `saves/fs/` over
  the original image.

For example, importing `notes.txt` into **Device Root (shared) → My Documents**
makes it available to PocketPC/WinMobile games at `\My Documents\notes.txt`. Importing
another copy through **My Documents** gives that game its own version and
leaves the shared file intact.

When a writable volume rejects explicit file dates, PocketHLE-Reborn logs the
refusal and keeps the guest dates in the session and its snapshots.
A fresh launch reads the host dates. Read-only files and I/O errors still
fail the guest operation.
