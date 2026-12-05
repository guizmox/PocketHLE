"""One private host endpoint which forwards frames between the NIC probe and slirp."""
import argparse
import ctypes as C
from pathlib import Path
import selectors
import socket
import struct
import time

parser = argparse.ArgumentParser()
parser.add_argument("ready", type=Path)
parser.add_argument("capture", type=Path)
parser.add_argument("--echo-port", type=int, required=True)
args = parser.parse_args()


def allowed(frame):
    if len(frame) < 14:
        return False
    if frame[12:14] == b"\x08\x06":
        return len(frame) >= 42 and frame[38:42] == socket.inet_aton("10.0.2.2")
    if len(frame) < 42 or frame[12:14] != b"\x08\x00" or frame[23] != 17:
        return False
    udp_offset = 14 + (frame[14] & 15) * 4
    if udp_offset < 34 or len(frame) < udp_offset + 8:
        return False
    src_port, dst_port = struct.unpack_from("!HH", frame, udp_offset)
    target = frame[30:34]
    return (
        target == socket.inet_aton("10.0.2.2") and dst_port == args.echo_port
        or target == b"\xff" * 4 and (src_port, dst_port) == (68, 67)
    )
api = C.CDLL(str(Path(__file__).with_name("libpocket-nat-probe.so")))
signatures = {
    "nat_ipv4_new": ([C.c_bool], C.c_void_p),
    "nat_free": ([C.c_void_p], None),
    "nat_send": ([C.c_void_p, C.c_void_p, C.c_size_t], C.c_bool),
    "nat_receive": ([C.c_void_p, C.c_void_p, C.c_size_t], C.c_int),
    "nat_poll": ([C.c_void_p], C.c_int),
}
for name, (arguments, result) in signatures.items():
    call = getattr(api, name)
    call.argtypes = arguments
    call.restype = result

# Prototype: the demonstration runs against a local echo service only.
backend = api.nat_ipv4_new(True)
if backend is None:
    raise RuntimeError("Unable to initialize IPv4 frame adapter")
try:
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as link, selectors.DefaultSelector() as selector:
        link.setblocking(False)
        link.bind(("127.0.0.1", 0))
        descriptor = args.ready.with_suffix(".tmp")
        descriptor.write_text(f"127.0.0.1:{link.getsockname()[1]}")
        descriptor.replace(args.ready)
        selector.register(link, selectors.EVENT_READ)
        peer = None
        buf = C.create_string_buffer(1518)
        end = time.monotonic() + 40
        with args.capture.open("w", encoding="ascii") as capture:
            while time.monotonic() < end:
                if selector.select(0.005):
                    for _ in range(32):
                        try:
                            frame, addr = link.recvfrom(1519)
                        except BlockingIOError:
                            break
                        if peer is not None and peer != addr:
                            continue
                        if allowed(frame) and api.nat_send(backend, frame, len(frame)):
                            peer = addr
                            print("tx", frame.hex(), file=capture, flush=True)
                if api.nat_poll(backend) < 0:
                    raise RuntimeError("Unable to poll NAT sockets")
                for _ in range(32):
                    count = api.nat_receive(backend, buf, len(buf))
                    if count == 0:
                        break
                    if count < 0:
                        raise RuntimeError("NAT produced an oversized frame")
                    if peer:
                        reply = buf.raw[:count]
                        try:
                            link.sendto(reply, peer)
                        except (BlockingIOError, FileNotFoundError, ConnectionRefusedError):
                            continue
                        print("rx", reply.hex(), file=capture, flush=True)
finally:
    api.nat_free(backend)
    args.ready.unlink(missing_ok=True)
