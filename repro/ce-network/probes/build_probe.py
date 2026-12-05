"""Generate a small ARM PE that tries the CE image's original NDIS entry point."""
from pathlib import Path
import struct
import sys

out = Path(sys.argv[1])
dll = sys.argv[2]
export = sys.argv[3]
context = sys.argv[4] if len(sys.argv) > 4 else r"Drivers\Builtin\Ndis"
preferred = 0x10000
rva = 0x1000
section = bytearray(0x600)
code = [
    0xe92d4010, # push {r4,lr}
    0xe59f0040, # ldr r0, library
    0xe59fc040, # ldr ip, load IAT address
    0xe59cc000, # ldr ip,[ip]
    0xe12fff3c, # blx ip
    0xe3500000, # cmp r0,#0
    0x0a00000a, # beq exit
    0xe59f102c, # ldr r1, entry name
    0xe59fc02c, # ldr ip, resolve IAT address
    0xe59cc000, # ldr ip,[ip]
    0xe12fff3c, # blx ip
    0xe3500000, # cmp r0,#0
    0x0a000004, # beq exit
    0xe1a0c000, # mov ip,r0
    0xe59f0018, # ldr r0, context
    0xe3a01000, # mov r1,#0
    0xe3a02000, # mov r2,#0
    0xe12fff3c, # blx ip
    0xe8bd4010, # pop {r4,lr}
    0xe12fff1e, # bx lr
]
va = lambda pos: preferred + rva + pos
literals = {0x4c: va(0x80), 0x50: va(0x260), 0x54: va(0xc0), 0x58: va(0x264), 0x5c: va(0x100)}
for i, word in enumerate(code):
    struct.pack_into("<I", section, i * 4, word)
section[0x4c:0x50] = struct.pack("<I", 0xe12fff1e)  # keep the second exit instruction
for at, value in literals.items():
    struct.pack_into("<I", section, at + 4, value)
# Recalculate PC-relative literal slots after laying out the instructions.
for at, rd, literal in [(4, 0, 0x50), (8, 12, 0x54), (28, 1, 0x58), (32, 12, 0x5c), (56, 0, 0x60)]:
    struct.pack_into("<I", section, at, 0xe59f0000 | rd << 12 | (literal - (at + 8)))
for at, value in [(0x80, dll), (0xc0, export), (0x100, context)]:
    data = value.encode("utf-16le") + b"\0\0"
    section[at:at+len(data)] = data

struct.pack_into("<IIIII", section, 0x200, rva+0x240, 0, 0, rva+0x280, rva+0x260)
for at in [0x240, 0x260]:
    struct.pack_into("<III", section, at, rva+0x2a0, rva+0x2b0, 0)
section[0x280:0x28c] = b"COREDLL.dll\0"
section[0x2a0:0x2af] = b"\0\0LoadLibraryW\0"
section[0x2b0:0x2c2] = b"\0\0GetProcAddressW\0"
header = bytearray(0x200)
header[:2] = b"MZ"
struct.pack_into("<I", header, 0x3c, 0x80)
header[0x80:0x84] = b"PE\0\0"
struct.pack_into("<HHIIIHH", header, 0x84, 0x1c0, 1, 0, 0, 0, 0xe0, 0x0102)
o = 0x98
struct.pack_into("<H", header, o, 0x10b)
struct.pack_into("<IIIIIIII", header, o+4, 0x600, 0, 0, rva, rva, rva, preferred, 0x1000)
struct.pack_into("<I", header, o+36, 0x200)
struct.pack_into("<HHHHHH", header, o+40, 4, 0, 0, 0, 4, 0)
struct.pack_into("<IIIHH", header, o+56, 0x2000, 0x200, 0, 9, 0)
struct.pack_into("<IIIIII", header, o+72, 0x40000, 0x1000, 0x40000, 0x1000, 0, 16)
struct.pack_into("<II", header, o+104, rva+0x200, 40)
struct.pack_into("<II", header, o+192, rva+0x260, 12)
s = o + 0xe0
header[s:s+8] = b".text\0\0\0"
struct.pack_into("<IIIIIIHHI", header, s+8, 0x600, rva, 0x600, 0x200, 0, 0, 0, 0, 0xe0000060)
out.write_bytes(header+section)
