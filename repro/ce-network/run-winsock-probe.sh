#!/usr/bin/env bash
set -euo pipefail

suite="$(cd "$(dirname "$0")" && pwd)"
workspace="$(cd "$suite/../.." && pwd)"
binary="${1:-$suite/ne2000-ce6/pockethle-udp-frame-probe}"
expected_direct_status="${2:-unimplemented}"
image="$suite/probe-ce6"
out="$suite/ne2000-ce6/winsock-probe"
program="$image/Windows/winsock-probe.exe"
native=probe-winsock.dll

mkdir -p "$out"
cp "$suite/isa-ce6/registry.json" "$out/registry.json"
# Load the image's native implementation instead of the built-in ws2 handler.
cp "$image/Windows/ws2.dll" "$image/Windows/$native"
export TMPDIR="$workspace/build-tools/tmp" POCKETHLE_NE2000_PROBE=1
export RUST_LOG=info,pocket_winceapi::coredll::ne2000_probe=warn

run() {
    local dll="$1" watch
    watch="$(
        python3 "$suite/probes/ethernet_io.py" "$program" --winsock --winsock-library "$dll" |
            awk '$1 == "wsa_error" { print $2 }'
    )"
    test -n "$watch"
    "$binary" run "$program" --ce-root "$image" --ce-data "$out" --ce-version 6 \
        --cpu unicorn --max-slices 17000 --watch "$watch" \
        --trace-json "$out/trace-$dll.jsonl" >"$out/$dll.log" 2>&1
}

run ws2.dll
rg 'R0=0x0000273f' "$out/ws2.dll.log"
rg 'R10=0xffffffff' "$out/ws2.dll.log"

# The pre-integration native build faults when socket() enters AFD.
status=0
run "$native" || status=$?
printf 'Native Winsock probe exit status %d\n' "$status"
rg 'FETCH unmapped.*pc=0xf100b390' "$out/$native.log"

python3 - "$out/trace-$native.jsonl" "$expected_direct_status" <<'PY'
import json
import sys

with open(sys.argv[1]) as trace:
    relevant = [
        call for line in trace
        if (call := json.loads(line))["name"] in (
            "RegisterAPISet", "RegisterDirectMethods", "SetAPIErrorHandler"
        )
    ]
published = next(call for call in relevant if call["name"] == "RegisterAPISet"
                 and call["args"][1] == 0x53)
assert published["ret"] == 1, published
direct = next(call for call in relevant if call["name"] == "RegisterDirectMethods"
              and call["args"][0] == published["args"][0])
expected_status = sys.argv[2]
assert direct["status"] == expected_status, direct
if expected_status == "ok":
    assert direct["ret"] == 1, direct
    callback = next(call for call in relevant if call["name"] == "SetAPIErrorHandler"
                    and call["args"][0] == published["args"][0])
    assert callback["status"] == "unimplemented", callback
    print("AFD registered the direct table and reached its error-handler registration")
else:
    assert direct["ret"] == 0, direct
    print("AFD publishes API set 0x53; its direct method table is rejected before native socket()")
PY
