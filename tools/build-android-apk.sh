#!/usr/bin/env bash
set -euo pipefail
android_root="$(cd "$(dirname "$0")/.." && pwd)"
# Preserve the local/WSL workflow's app-debug.apk and persistent SDK debug key.
# GitHub Actions continues to produce release APKs with stable/unsigned signing.
android_build_type="${1:-${POCKETHLE_ANDROID_BUILD_TYPE:-}}"
if [[ -z "$android_build_type" ]]; then
    if [[ "${GITHUB_ACTIONS:-false}" == true ]]; then
        android_build_type=release
    else
        android_build_type=debug
    fi
fi
case "$android_build_type" in
    debug) android_gradle_task=assembleDebug;;
    release) android_gradle_task=assembleRelease;;
    *) echo 'Usage: bash tools/build-android-apk.sh [debug|release]' >&2; exit 2;;
esac
if [[ $# -gt 1 ]]; then
    echo 'Usage: bash tools/build-android-apk.sh [debug|release]' >&2
    exit 2
fi
# Public CI releases must be installable. PRs may still compile without secrets.
if [[ "${GITHUB_ACTIONS:-false}" == true && "$android_build_type" == release \
      && "${GITHUB_EVENT_NAME:-}" != pull_request ]]; then
    for android_secret in POCKETHLE_KEYSTORE POCKETHLE_KEYSTORE_PASSWORD POCKETHLE_KEY_ALIAS POCKETHLE_KEY_PASSWORD; do
        if [[ -z "${!android_secret:-}" ]]; then
            echo 'Missing Android signing secrets: refusing to produce an unsigned public APK. Run tools/setup-android-signing.bat and configure GitHub Actions secrets.' >&2
            exit 1
        fi
    done
fi
: "${ANDROID_HOME:?Set ANDROID_HOME to the Android SDK installed in Linux/WSL2 or macOS}"
python3 "$android_root/tools/android-native-freshness.py" check
android_gradle_version=8.10.2
android_gradle_dir="$android_root/target/tools/gradle-$android_gradle_version"
if [[ ! -x "$android_gradle_dir/bin/gradle" ]]; then
    mkdir -p "$android_root/target/tools"
    android_download="$android_root/target/tools/gradle-$android_gradle_version-bin.zip"
    curl --fail --location --retry 3 "https://services.gradle.org/distributions/gradle-$android_gradle_version-bin.zip" -o "$android_download"
    curl --fail --location --retry 3 "https://services.gradle.org/distributions/gradle-$android_gradle_version-bin.zip.sha256" -o "$android_download.sha256"
    printf '%s  %s\n' "$(tr -d '\r\n' < "$android_download.sha256")" "$android_download" | sha256sum -c -
    unzip -q -o "$android_download" -d "$android_root/target/tools"
fi
python3 "$android_root/tools/check-android-native.py"
gradle_command=("$android_gradle_dir/bin/gradle" -p "$android_root/frontends/pocket-android"
                --no-daemon testDebugUnitTest "$android_gradle_task")

# Only retry failed dependency transfers. Keep native builds and signing checks
# outside this loop, and inspect only the current attempt's failure report.
run_gradle_ci() (
    local log status delay
    log="$(mktemp)"
    trap 'rm -f "$log"' EXIT
    for delay in 30 90 0; do
        if "${gradle_command[@]}" 2>&1 | tee "$log"; then
            return 0
        else
            status=$?
        fi
        if (( delay == 0 )) || ! awk '
            /^\* What went wrong:/ { failure = 1 }
            /^\* Try:/ { failure = 0 }
            failure && /Could not (GET|HEAD) / { transfer = 1 }
            failure && transfer && /Received status code [45][0-9][0-9] from server/ {
                if (/status code (408|429|500|502|503|504) /) retry = 1
                else permanent = 1
            }
            failure && transfer && /Read timed out|Connect timed out|Connection reset|Temporary failure in name resolution/ { retry = 1 }
            END { exit (!retry || permanent) }
        ' "$log"; then
            return "$status"
        fi
        echo "::warning::Gradle dependency download failed. Retrying in ${delay}s."
        sleep "$delay"
    done
)

if [[ "${GITHUB_ACTIONS:-false}" == true ]]; then
    run_gradle_ci
else
    "${gradle_command[@]}"
fi
android_apk_dir="$android_root/frontends/pocket-android/app/build/outputs/apk/$android_build_type"
android_version="$(python3 - "$android_root/Cargo.toml" <<'PYVERSION'
import pathlib, re, sys
print(re.search(r'^version\s*=\s*"([^"]+)"', pathlib.Path(sys.argv[1]).read_text(), re.M)[1])
PYVERSION
)"
mkdir -p "$android_root/dist/android"
if [[ "$android_build_type" == debug ]]; then
    android_apk="$android_apk_dir/app-debug.apk"
    android_output="$android_root/dist/android/PocketHLE-Reborn-$android_version-android-debug.apk"
    "$ANDROID_HOME/build-tools/35.0.0/apksigner" verify --verbose --print-certs "$android_apk"
    echo 'Local debug APK: signed with the persistent Android SDK debug key.'
elif [[ -n "${POCKETHLE_KEYSTORE:-}" ]]; then
    android_apk="$android_apk_dir/app-release.apk"
    android_output="$android_root/dist/android/PocketHLE-Reborn-$android_version-android-arm64.apk"
    "$ANDROID_HOME/build-tools/35.0.0/apksigner" verify --verbose --print-certs "$android_apk"
else
    android_apk="$android_apk_dir/app-release-unsigned.apk"
    android_output="$android_root/dist/android/PocketHLE-Reborn-$android_version-android-arm64-unsigned.apk"
    echo "No signing secrets: producing an explicitly unsigned APK. No temporary debug key is used."
fi
python3 - "$android_apk" "$android_root/frontends/shared-assets/shaders/smaa" <<'PYAPK'
from pathlib import Path, PurePosixPath
import sys
from zipfile import ZipFile

with ZipFile(sys.argv[1]) as apk:
    names = apk.namelist()
    libraries = {
        path
        for name in names
        if (path := PurePosixPath(name)).suffix == ".so" and path.parts[0] == "lib"
    }
    bridge = PurePosixPath("lib/arm64-v8a/libpockethle_jni.so")
    if bridge not in libraries or any(path.parent != bridge.parent for path in libraries):
        raise SystemExit("APK must contain the PocketHLE arm64-v8a bridge and only arm64-v8a libraries.")

    source = Path(sys.argv[2])
    for name in ("SMAA.glsl", "AreaTex.bin", "SearchTex.bin", "edges.frag",
                 "weights.frag", "blend.frag", "LICENSE.txt"):
        asset = f"assets/shaders/smaa/{name}"
        if names.count(asset) != 1:
            raise SystemExit(f"APK must contain exactly one {asset}.")
        if apk.read(asset) != (source / name).read_bytes():
            raise SystemExit(f"APK asset differs from the shared SMAA source: {asset}.")
PYAPK
LD_LIBRARY_PATH="$ANDROID_HOME/build-tools/35.0.0/lib64${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" \
    "$ANDROID_HOME/build-tools/35.0.0/zipalign" -c -P 16 -v 4 "$android_apk"
cp "$android_apk" "$android_output"
echo "APK: $android_output"
echo "Gradle APK: $android_apk"
