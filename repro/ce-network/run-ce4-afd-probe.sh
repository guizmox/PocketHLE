#!/usr/bin/env bash
set -euo pipefail

suite="$(cd "$(dirname "$0")" && pwd)"
binary="${1:-$suite/ne2000-ce6/pockethle-ce4-afd-probe}"
point="${2:-wsa_lifetime}"
image="${CE4_TEST_ROOT:-$suite/probe-ce4}"
out="${CE4_TEST_OUT:-$suite/ne2000-ce6/afd-dispatch-ce4}"
program="$image/Windows/afd-lifetime-probe.exe"
registry="${CE4_TEST_REGISTRY:-$suite/ndis-init-ce4/registry.json}"
mkdir -p "$out"
cp "$registry" "$out/registry.json"
if [ "${IPV4_ONLY:-0}" = 1 ]; then
    python3 "$suite/probes/ipv4_profile.py" "$out/registry.json" --minimal
fi
watch="$(
    python3 "$suite/probes/ethernet_io.py" "$program" --winsock --winsock-library ws2.dll \
        --afd-entry AfdInitialize --socket-lifetime |
        awk -v point="$point" '$1 == point { print $2 }'
)"
test -n "$watch"
export TMPDIR="${TMPDIR:-$out/tmp}" POCKETHLE_NATIVE_CE_API=1
mkdir -p "$TMPDIR"
unset POCKETHLE_NE2000_PROBE POCKETHLE_NE2000_FRAME_ENDPOINT
export RUST_LOG="${RUST_LOG:-warn}"
status=0
"$binary" run "$program" --ce-root "$image" --ce-data "$out" --ce-version 4 \
    --cpu unicorn --max-slices "${MAX_SLICES:-150000}" --watch "$watch" \
    --trace-json "$out/trace-$point.jsonl" >"$out/$point.log" 2>&1 || status=$?
rg -A7 'watch hit|cpu crashed|main loop hit|Unavailable CE API' "$out/$point.log" | tail -35 || true
if [ "${EXPECT_SUCCESS:-0}" = 1 ]; then
    test "$point" = wsa_lifetime
    test "$status" -eq 0
    python3 - "$out/$point.log" "$out/trace-$point.jsonl" <<'PY'
import json
import re
import sys
from pathlib import Path

log = Path(sys.argv[1]).read_text()
assert "watch hit" in log, log.splitlines()[-12:]
dump = log.split("watch hit", 1)[1]
regs = {int(reg): int(value, 16) for reg, value in re.findall(r"R(\d+)=0x([\da-f]+)", dump)}
assert regs[8] != 0, "AfdInitialize failed"
assert regs[2] == 0, "WSAStartup failed"
assert regs[10] not in (0, 0xFFFFFFFF), "socket failed"
assert regs[1] == regs[0] == 0, ("closesocket or WSACleanup failed", regs)
with open(sys.argv[2]) as trace:
    calls = [json.loads(line) for line in trace]
assert any(c["name"] == "RegisterAPISet" and c["args"][1] == 0x8000000B and c["ret"] == 1 for c in calls)
assert any(c["name"] == "CreateAPIHandle" and c["ret"] != 0 for c in calls)
print("Verified CE4 AFD registration, IPv4 socket creation, closesocket and WSACleanup.")
PY
fi
python3 - "$out/trace-$point.jsonl" <<'PY'
import json
import sys
important = {"CreateAPISet", "RegisterAPISet", "CreateAPIHandle", "VerifyAPIHandle",
             "MapCallerPtr", "MapPtrToProcess", "SetLastError"}
with open(sys.argv[1]) as trace:
    calls = [call for line in trace if (call := json.loads(line))["name"] in important]
for call in calls[-30:]:
    print(call["name"], [hex(arg) for arg in call["args"]], hex(call["ret"]), call["status"])
PY
exit "$status"
