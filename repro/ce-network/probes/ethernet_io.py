"""Generate an ARM/WinCE PE which sends an experimental Ethernet frame via NDISUIO."""
import argparse
from functools import cache
import struct
import subprocess
import sys
from pathlib import Path

parser = argparse.ArgumentParser()
parser.add_argument("output", type=Path)
parser.add_argument("--frame", type=Path)
parser.add_argument("--prelude", type=Path)
parser.add_argument("--read", action="store_true")
parser.add_argument("--winsock", action="store_true")
parser.add_argument("--winsock-library", default="ws2.dll")
parser.add_argument("--afd-entry", default="Init")
parser.add_argument("--afd-socket-direct", action="store_true")
parser.add_argument("--bind-ipv4", action="store_true")
parser.add_argument("--socket-lifetime", action="store_true")
parser.add_argument("--udp-echo-port", type=int)
args = parser.parse_args()
if args.udp_echo_port is not None and not (
    args.winsock and 1 <= args.udp_echo_port <= 65535
):
    parser.error("--udp-echo-port requires --winsock and a valid UDP port")
output = args.output
subprocess.run(
    [sys.executable, Path(__file__).with_name("build_probe.py"), output, "ndis.dll", "NDS_Init"],
    check=True,
)
image = bytearray(output.read_bytes())
guest = 0x11000
section = 0x200
# Move the original import directory beyond the expanded code/data.
imports = image[section + 0x200 : section + 0x2e0]
image[section + 0x200 :] = bytes(0x800)
image[section + 0x800 : section + 0x8e0] = imports
for slot in [0x800, 0x80c, 0x810, 0x840, 0x844, 0x860, 0x864]:
    value, = struct.unpack_from("<I", image, section + slot)
    struct.pack_into("<I", image, section + slot, value + 0x600)
for offset, value in [(0x98 + 4, 0xA00), (0x98 + 104, 0x1800),
                      (0x98 + 192, 0x1860), (0x178 + 8, 0xA00), (0x178 + 16, 0xA00)]:
    struct.pack_into("<I", image, offset, value)
words = []
literals = {}
data_top = 0x300
marks = {}


def instruction(word):
    words.append(word)


def constant(reg, value):
    if 0 <= value <= 255:
        instruction(0xE3A00000 | reg << 12 | value)
    else:
        literals[len(words)] = (reg, value)
        instruction(0)


def data(value):
    global data_top
    addr = data_top
    image[section + addr : section + addr + len(value)] = value
    data_top += (len(value) + 3) & ~3
    return guest + addr


@cache
def name(value):
    return data(value.encode("utf-16le") + b"\0\0")


def move(dst, src):
    instruction(0xE1A00000 | dst << 12 | src)


def before(label):
    marks[label] = guest + 4 * len(words)


def blx(reg):
    instruction(0xE12FFF30 | reg)


def library(dll, out):
    constant(0, name(dll))
    blx(6)
    move(out, 0)


def function(module, function_name):
    move(0, module)
    constant(1, name(function_name))
    blx(7)
    move(12, 0)


def invoke(args):
    for offset, value in enumerate(args[4:]):
        constant(0, value)
        instruction(0xE58D0000 | (offset * 4))  # str r0,[sp,#offset]
    for index, value in enumerate(args[:4]):
        if isinstance(value, tuple):
            move(index, value[0])
        else:
            constant(index, value)
    blx(12)


instruction(0xE92D45F0)  # push {r4-r8,r10,lr}, then align stack
instruction(0xE24DD014)  # reserve four stacked args plus alignment
constant(6, guest + 0x860)
instruction(0xE5966000)
constant(7, guest + 0x864)
instruction(0xE5977000)

library("ndis.dll", 4)
function(4, "NDS_Init")
invoke([name(r"Drivers\Builtin\Ndis"), 0, 0])
before("ndis_init")
if args.winsock:
    library("afd.dll", 5)
    function(5, args.afd_entry)
    invoke([name(r"Drivers\Builtin\AFD"), 0, 0])
    before("afd_init")
    move(8, 0)
    if args.bind_ipv4:
        bind_status = data(struct.pack("<I", 0xffffffff))
        function(4, "NdisBindProtocolsToAdapter")
        invoke([bind_status, name("NE20001"), name("TCPIP")])
        constant(0, bind_status)
        instruction(0xE5900000)
        before("tcpip_bind")
    library(args.winsock_library, 5)
    function(5, "WSAStartup")
    invoke([0x202, data(bytes(408))])
    before("wsa_startup")
    if args.socket_lifetime:
        instruction(0xE58D000C)  # str r0,[sp,#12]: preserve WSAStartup status
    if args.afd_socket_direct:
        constant(12, 0xF100B3F8)
        invoke([2, 2, 17, 1, 0])
    else:
        function(5, "socket")
        invoke([2, 2, 17])  # AF_INET, SOCK_DGRAM, IPPROTO_UDP
    before("wsa_socket")
    move(10, 0)
    function(5, "WSAGetLastError")
    invoke([])
    before("wsa_error")
    if args.socket_lifetime:
        function(5, "closesocket")
        invoke([(10,)])
        instruction(0xE58D0008)  # str r0,[sp,#8]: preserve closesocket status
        function(5, "WSACleanup")
        invoke([])
        instruction(0xE59D1008)  # ldr r1,[sp,#8]
        instruction(0xE59D200C)  # ldr r2,[sp,#12]
        before("wsa_lifetime")
    if args.udp_echo_port is not None:
        message = b"wince-winsock-udp"
        remote = struct.pack("<H", 2) + struct.pack("!H4s", args.udp_echo_port, bytes((10, 0, 2, 2)))
        remote = data(remote.ljust(16, b"\0"))
        function(5, "sendto")
        invoke([(10,), data(message), len(message), 0, remote, 16])
        before("wsa_send")
        move(8, 0)
        function(5, "WSAGetLastError")
        invoke([])
        before("wsa_send_error")
        receive = data(bytes(24))
        sender = data(bytes(16))
        sender_len = data(struct.pack("<I", 16))
        function(5, "recvfrom")
        invoke([(10,), receive, 24, 0, sender, sender_len])
        before("wsa_receive")
        move(8, 0)
        function(5, "closesocket")
        invoke([(10,)])
        before("wsa_close")
        instruction(0xE58D000C)  # str r0,[sp,#12]: preserve closesocket result
        function(5, "WSACleanup")
        invoke([])
        move(0, 8)
        constant(1, receive)
        instruction(0xE89100FC)  # ldm r1,{r2-r7}: capture the complete reply
        instruction(0xE59D100C)  # ldr r1,[sp,#12]
        before("wsa_udp_done")
else:
    library("ndisuio.dll", 5)
    function(5, "UIO_Init")
    invoke([name(r"Drivers\Builtin\NdisUio"), 0, 0])
    before("uio_init")
    move(8, 0)
    bind_status = data(bytes(4))
    function(4, "NdisBindProtocolsToAdapter")
    invoke([bind_status, name("NE20001"), name("NDISUIO")])
    constant(0, bind_status)
    instruction(0xE5900000)
    before("ndis_bind")
    function(5, "UIO_Open")
    invoke([(8,), 0xC0000000, 3])
    before("uio_open")
    move(8, 0)

    result = data(bytes(4))


    def ioctl(code, payload, length):
        function(5, "UIO_IOControl")
        constant(0, 0)
        instruction(0xE58D0000)
        instruction(0xE58D0004)
        constant(0, result)
        instruction(0xE58D0008)
        invoke([(8,), code, payload, length])


    ioctl(0x120800, name("NE20001"), 14)
    before("uio_bind")
    move(10, 0)

    if args.frame:
        frame = args.frame.read_bytes()
    else:
        frame = bytes.fromhex("02504f434b02 02504f434b01 88b5") + b"PocketHLE local Ethernet probe"
        frame = frame.ljust(60, b"\0")

    if args.read:
        ioctl(0x120808, data(frame[12:14]), 2)
        before("uio_filter")

    if args.prelude:
        prelude = args.prelude.read_bytes()
        function(5, "UIO_Write")
        invoke([(8,), data(prelude), len(prelude)])
        before("uio_prelude")

    function(5, "UIO_Write")
    invoke([(8,), data(frame), len(frame)])
    before("uio_write")
    move(10, 0)

    if args.read:
        received = data(bytes(120))
        function(5, "UIO_Read")
        invoke([(8,), received, 120])
        move(10, 0)
        constant(1, received + 40)
        instruction(0xE89100FC)  # ldm r1,{r2-r7}: capture UDP payload at frame offset 42
        before("uio_read")

    function(5, "UIO_Close")
    invoke([(8,)])
move(0, 10)
before("done")
instruction(0xE28DD014)
instruction(0xE8BD45F0)
instruction(0xE12FFF1E)

pool = {}
for index, (reg, value) in literals.items():
    if value not in pool:
        pool[value] = len(words)
        words.append(value)
    words[index] = 0xE59F0000 | reg << 12 | (pool[value] - index - 2) * 4
assert len(words) * 4 <= 0x300
assert data_top <= 0x800
image[section : section + 4 * len(words)] = struct.pack(f"<{len(words)}I", *words)
output.write_bytes(image)
for label, addr in marks.items():
    print(label, f"0x{addr:x}")
