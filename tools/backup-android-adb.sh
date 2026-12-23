#!/usr/bin/env bash
# Create a PocketHLE-Reborn restore ZIP. Never uninstall or alter app data.
set -euo pipefail
script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
export PATH="$script_dir/platform-tools:$script_dir:$PATH"
trap 'echo "Backup did not finish. KEEP THE APP INSTALLED. Check the error above." >&2' ERR
finish() {
    result=$?
    [[ -z "${scratch:-}" ]] || rm -rf -- "$scratch"
    if [[ -t 0 ]]; then
        printf '\nPress any key to close this window...'
        IFS= read -r -s -n 1 _key || true
        printf '\n'
    fi
    exit "$result"
}
scratch=
trap finish EXIT
output=${1:-"PocketHLE-backup-$(date +%Y%m%d-%H%M%S).zip"}
serial=${2:-}
cat <<'INTRO'
PocketHLE-Reborn - Android library rescue backup
----------------------------------------
This saves your games, settings and saves to a ZIP on this computer.
It NEVER uninstalls PocketHLE-Reborn or modifies its library.

Before starting:
  - Install Android Platform Tools (adb), zip, unzip, tar and either Python 3.9+ or jq.
    Debian/Ubuntu: sudo apt install adb zip unzip tar python3
  - Enable USB debugging on the Android device and connect it by USB.
  - Unlock the device and accept its USB debugging authorization prompt.
  - Close any running game/import and leave enough disk space for TWO copies
    of your library (temporary files plus the finished ZIP).
  - If several devices are connected, provide the device serial as argument 2.


ADB download (official, Windows/Linux):
  https://developer.android.com/tools/releases/platform-tools
Extract the download, then put the platform-tools folder beside this script,
or add its full path to PATH. Android Studio is NOT required.

To enable ADB / USB debugging on the phone or handheld:
  1. Open Settings > About phone (or About device).
  2. Tap Build number seven times; enter your PIN if asked.
     Samsung: About phone > Software information > Build number.
  3. Open Settings > System > Developer options (location varies by device).
  4. Enable USB debugging. Bootloader unlocking / OEM unlocking is NOT needed.
  5. Connect a USB data cable, unlock the device, and accept Allow USB debugging.
  6. If ADB says unauthorized, check that authorization prompt on the device.
Official guide: https://developer.android.com/studio/debug/dev-options

Do NOT uninstall PocketHLE-Reborn until this script reports "Verified backup".
INTRO
for command in adb zip unzip tar find grep; do
    command -v "$command" >/dev/null || { echo "Missing command: $command" >&2; exit 1; }
done
checker="$script_dir/backup-android-adb.py"
if command -v python3 >/dev/null && [[ -f "$checker" ]]; then
    validator=python
elif command -v jq >/dev/null; then
    validator=jq
else
    echo 'Keep the included Python helper with this script and install python3, or install jq.' >&2
    exit 1
fi
[[ ! -e "$output" && ! -L "$output" ]] || { echo "Output already exists: $output" >&2; exit 1; }
output_dir=$(cd -- "$(dirname -- "$output")" && pwd)
output="$output_dir/$(basename -- "$output")"
scratch=$(mktemp -d "$output_dir/.pockethle-rescue.XXXXXXXX")

adb_cmd=(adb)
[[ -z "$serial" ]] || adb_cmd+=(-s "$serial")
fail() { echo "$* KEEP THE APP INSTALLED." >&2; exit 1; }
echo "[1/4] Checking the ADB connection..."
"${adb_cmd[@]}" get-state
echo "[2/4] Stopping PocketHLE-Reborn and copying its library (large libraries may take a while)..."
"${adb_cmd[@]}" shell am force-stop com.pockethle.app
library="$scratch/library"
external=/sdcard/Android/data/com.pockethle.app/files/library
if ! "${adb_cmd[@]}" pull "$external" "$library" || [[ ! -f "$library/library.json" ]]; then
    echo "Direct access unavailable. Trying the installed debug app (run-as)..."
    rm -rf -- "$library"
    for source in "$external" /data/user/0/com.pockethle.app/files/library; do
        if ! "${adb_cmd[@]}" exec-out run-as com.pockethle.app tar -C "$source" -cf - . > "$scratch/rescue.tar"; then
            continue
        fi
        # Reject links, special files and paths outside the destination before extraction.
        tar -tf "$scratch/rescue.tar" > "$scratch/names" || continue
        tar -tvf "$scratch/rescue.tar" > "$scratch/types" || continue
        if grep -qvE '^[-d]' "$scratch/types"; then fail 'Unsafe TAR entry.'; fi
        while IFS= read -r name; do
            case "$name" in /*|*\\*|*:*|../*|*/../*|*/..) fail 'Unsafe TAR path.' ;; esac
        done < "$scratch/names"
        mkdir -p "$library"
        if tar -xf "$scratch/rescue.tar" -C "$library" --no-same-owner --no-same-permissions && [[ -f "$library/library.json" ]]; then
            break
        fi
        rm -rf -- "$library"
    done
    rm -f -- "$scratch/rescue.tar"
fi
[[ -f "$library/library.json" ]] || fail 'Android refused access; no usable backup created.'
[[ -z "$(find "$library" ! -type d ! -type f -print -quit)" ]] || fail 'Links/special files are unsupported.'
[[ -z "$(find "$library" -mindepth 1 -maxdepth 1 -iname '__pockethle_backup__.json' -print -quit)" ]] ||
    fail 'Reserved backup marker in library.'
if [[ "$validator" == python ]]; then
    python3 "$checker" --check-catalogue "$library/library.json"
else
    jq -es '
        def game:
            type == "object" and (.display_name | type == "string")
            and (.source_cab | type == "string")
            and (.executable | type == "string" and length > 0)
            and (.id | type == "string" and length > 0 and . != "." and . != ".."
                 and (test("[^a-zA-Z0-9._-]") | not));
        length == 1 and (.[0] | type == "object" and (.games | type == "array")
            and (has("schema_version") == false or .schema_version == 0 or .schema_version == 1)
            and all(.games[]; game)
            and ((.games | length) == ([.games[].id | ascii_downcase] | unique | length)))' \
        "$library/library.json" >/dev/null || fail 'Invalid or unsupported library.json.'
fi
echo "[3/4] Creating the restore ZIP..."
printf '%s' '{"format":"PocketHLE","version":1}' > "$library/__pockethle_backup__.json"
(cd "$library" && zip -q -r "$scratch/backup.zip" .)
echo "[4/4] Verifying every ZIP entry..."
unzip -tq "$scratch/backup.zip" || fail 'ZIP validation failed.'
unzip -Z1 "$scratch/backup.zip" | grep -Fx 'library.json' >/dev/null || fail 'Missing catalogue.'
# Hard link publishes the verified ZIP atomically without overwriting an existing file.
ln -T -- "$scratch/backup.zip" "$output" || fail 'Cannot publish ZIP (destination already exists?).'
echo "Verified backup: $output"
echo 'Keep a separate copy of this ZIP before uninstalling anything.'
echo 'After installing the new APK, use PocketHLE-Reborn: Restore library backup (ZIP).'
echo 'If ADB reports unauthorized, unlock the device and allow USB debugging.'

