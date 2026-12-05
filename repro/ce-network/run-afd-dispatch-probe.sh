#!/usr/bin/env bash
set -euo pipefail

suite="$(cd "$(dirname "$0")" && pwd)"
workspace="$(cd "$suite/../.." && pwd)"
binary="${1:-$suite/ne2000-ce6/pockethle-afd-dispatch-probe}"
point="${2:-wsa_error}"
image="$suite/probe-ce6"
out="$suite/ne2000-ce6/afd-dispatch"
program="$image/Windows/winsock-probe.exe"
mkdir -p "$out"
cp "$suite/isa-ce6/registry.json" "$out/registry.json"
if [ "${IPV4_ONLY:-0}" = 1 ]; then
    python3 "$suite/probes/ipv4_profile.py" "$out/registry.json" --minimal
fi
cp "$image/Windows/ws2.dll" "$image/Windows/probe-winsock.dll"
options=(--winsock --winsock-library probe-winsock.dll)
if [ "${AFD_SOCKET_DIRECT:-0}" = 1 ]; then
    options+=(--afd-socket-direct)
fi
watch="$(
    python3 "$suite/probes/ethernet_io.py" "$program" "${options[@]}" |
        awk -v point="$point" '$1 == point { print $2 }'
)"
test -n "$watch"
export TMPDIR="$workspace/build-tools/tmp" POCKETHLE_NE2000_PROBE=1
export RUST_LOG="${RUST_LOG:-info,pocket_winceapi::coredll::ne2000_probe=warn}"
status=0
"$binary" run "$program" --ce-root "$image" --ce-data "$out" --ce-version 6 \
    --cpu unicorn --max-slices "${MAX_SLICES:-17000}" --watch "$watch" \
    --trace-json "$out/trace-$point.jsonl" >"$out/$point.log" 2>&1 || status=$?
rg -i -A6 'RegisterDirectMethods|SetAPIErrorHandler|unimplemented call|crashed|watch hit' "$out/$point.log" | tail -65 || true
python3 - "$out/trace-$point.jsonl" <<'PY'
import json
import sys
important = {"CreateAPISet", "RegisterAPISet", "RegisterDirectMethods", "SetAPIErrorHandler",
             "CreateAPIHandle", "LockAPIHandle", "UnlockAPIHandle", "SetLastError"}
with open(sys.argv[1]) as trace:
    calls = [call for line in trace if (call := json.loads(line))["name"] in important]
for call in calls[-30:]:
    print(call["name"], [hex(arg) for arg in call["args"]], hex(call["ret"]), call["status"])
PY
exit "$status"
