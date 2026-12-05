"""Exercise the native CE6 miniport, NDISUIO and an isolated localhost UDP echo."""
import argparse
from collections import Counter
import json
import os
import re
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

import test_slirp_backend as packets
from test_slirp_backend import BROADCAST, GATEWAY, GUEST_IP, Nat, ethernet, ipv4, udp

parser = argparse.ArgumentParser()
parser.add_argument("binary", type=Path)
parser.add_argument("--mac", default=packets.GUEST_MAC.hex())
parser.add_argument("--winsock", action="store_true", help="use native socket/sendto/recvfrom")
parser.add_argument("--static", action="store_true", help="configure a static IPv4 address in CE6")
parser.add_argument("--bind-ipv4", action="store_true", help="request TCPIP binding after AFD startup")
parser.add_argument("--watch")
parser.add_argument("--max-slices", type=int, default=17000)
parser.add_argument("--reply-delay-ms", type=int, default=0)
parser.add_argument("--require-alias", action="store_true", help="verify matching forced-alias calls")
args = parser.parse_args()
guest_mac = bytes.fromhex(args.mac)
if len(guest_mac) != 6 or guest_mac[0] & 1:
    parser.error("--mac must be a six-byte unicast address")
packets.GUEST_MAC = guest_mac
suite = Path(__file__).resolve().parents[1]
workspace = suite.parents[1]
image = suite / "probe-ce6"
out = suite / "ne2000-ce6" / ("winsock-udp-echo" if args.winsock else "uio-udp-echo")
out.mkdir(exist_ok=True)
registry = json.loads((suite / "isa-ce6" / "registry.json").read_bytes())
# NDIS reads this per-adapter override before programming the receive filter.
registry["keys"][r"hklm\comm\ne20001\parms"]["networkaddress"] = {"Sz": guest_mac.hex()}
(out / "registry.json").write_text(json.dumps(registry))
if args.winsock:
    subprocess.run(
        [sys.executable, suite / "probes" / "ipv4_profile.py", out / "registry.json",
         *(["--static"] if args.static else [])],
        check=True,
    )
message = b"wince-winsock-udp" if args.winsock else b"arm-ne2000-request"
reply = b"native-packet-echo"
client_port = 40024
received = []
host = Nat(host_loopback=True)
try:
    gateway_mac = host.arp_gateway()
finally:
    host.close()

with tempfile.TemporaryDirectory(prefix="link-", dir=Path(__file__).parent) as temporary:
    pathname = Path(temporary) / "frame-endpoint.txt"
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as receiver:
        receiver.bind(("127.0.0.1", 0))
        receiver.settimeout(0.1)
        server_port = receiver.getsockname()[1]
        stopped = threading.Event()

        def echo():
            while not stopped.is_set():
                try:
                    payload, address = receiver.recvfrom(1024)
                except TimeoutError:
                    continue
                received.append(payload)
                if payload == message and not stopped.wait(args.reply_delay_ms / 1000):
                    receiver.sendto(reply, address)

        responder = threading.Thread(target=echo)
        program = image / "Windows" / ("winsock-echo-probe.exe" if args.winsock else "echo-probe.exe")
        if args.winsock:
            library = image / "Windows" / "probe-winsock.dll"
            library.write_bytes((image / "Windows" / "ws2.dll").read_bytes())
            program_options = [
                "--winsock", "--winsock-library", library.name, "--udp-echo-port", str(server_port)
            ]
            if args.bind_ipv4:
                program_options.append("--bind-ipv4")
            watch_point = "wsa_udp_done"
        else:
            frame = ipv4(gateway_mac, 17, udp(client_port, server_port, message))
            (out / "request.bin").write_bytes(frame)
            arp = ethernet(BROADCAST, 0x0806, bytes.fromhex("0001 0800 0604 0001") +
                           guest_mac + GUEST_IP + bytes(6) + GATEWAY)
            (out / "arp.bin").write_bytes(arp)
            program_options = ["--frame", out / "request.bin", "--prelude", out / "arp.bin", "--read"]
            watch_point = "uio_read"
        watch_table = subprocess.check_output(
            [sys.executable, suite / "probes" / "ethernet_io.py", program, *program_options],
            text=True,
        )
        (out / "watch.txt").write_text(watch_table)
        with (out / "host.log").open("w") as host_log:
            server = subprocess.Popen(
                [sys.executable, Path(__file__).with_name("frame_server.py"), pathname,
                 out / "frames.txt", "--echo-port", str(server_port)],
                stdout=host_log, stderr=subprocess.STDOUT,
            )
            responder.start()
            try:
                for _ in range(500):
                    if pathname.exists():
                        break
                    if server.poll() is not None:
                        raise RuntimeError("Host frame server exited")
                    time.sleep(0.01)
                else:
                    raise RuntimeError("Host frame endpoint was not published")
                environment = os.environ | {
                    "POCKETHLE_NE2000_PROBE": "1",
                    "POCKETHLE_NE2000_FRAME_ENDPOINT": pathname.read_text(),
                    "RUST_LOG": os.environ.get("RUST_LOG", "info,pocket_winceapi::coredll::ne2000_probe=debug"),
                    "TMPDIR": str(workspace / "build-tools" / "tmp"),
                }
                with (out / "log").open("w") as log:
                    subprocess.run(
                        [args.binary.resolve(), "run", program,
                         "--ce-root", image, "--ce-data", out, "--ce-version", "6",
                         "--cpu", "unicorn", "--max-slices", str(args.max_slices),
                         "--watch", dict(line.split() for line in watch_table.splitlines())[args.watch or watch_point],
                         "--trace-json", out / "trace.jsonl"],
                        stdout=log, stderr=subprocess.STDOUT, env=environment, timeout=20, check=True,
                    )
            finally:
                stopped.set()
                responder.join()
                server.terminate()
                server.wait(timeout=5)

log = (out / "log").read_text()
if args.watch:
    if "watch hit" not in log:
        raise SystemExit("Guest did not reach the requested watch")
    print(log.split("watch hit", 1)[1].split("Cpsr=", 1)[0].strip())
    raise SystemExit(0)
assert received == [message], f"No matching guest UDP packet at host: {received!r}"
assert "watch hit" in log, "Guest read did not return"
dump = log.split("watch hit", 1)[1]
values = dict((int(reg), int(value, 16)) for reg, value in re.findall(r"R(\d+)=0x([0-9a-f]+)", dump))
observed = b"".join(struct.pack("<I", values[index]) for index in range(2, 8))
udp_payload_offset = 0 if args.winsock else 2  # For NDISUIO R2 starts at Ethernet frame offset 40.
assert values[0] == (0 if args.winsock else 42) + len(reply), values[0]
assert observed[udp_payload_offset:udp_payload_offset + len(reply)] == reply, observed
if args.winsock:
    assert values[1] == 0, f"Native closesocket failed: {values[1]:#x}"
if args.require_alias:
    allocations = Counter()
    frees = Counter()
    with (out / "trace.jsonl").open() as calls:
        for line in calls:
            call = json.loads(line)
            address, source, size, flags = call["args"]
            if not flags & 0x80000000:
                continue
            if call["name"] == "CeAllocAsynchronousBuffer":
                assert call["ret"] == 0, call
                allocations[source, size, flags] += 1
            if call["name"] == "CeFreeAsynchronousBuffer":
                assert call["ret"] == 0, call
                frees[address, size, flags] += 1
    assert allocations and allocations == frees, (allocations, frees)
print(f"Verified the {len(reply)}-byte echo in the native WinCE ARM buffer")
