"""Reusable ARM guest and controlled API shims for HARDWARE DIAG smoke tests."""

import collections
import math
from pathlib import Path
import struct

import pefile
from unicorn import Uc, UC_ARCH_ARM, UC_MODE_ARM, UC_HOOK_CODE
from unicorn.arm_const import (
    UC_ARM_REG_R0,
    UC_ARM_REG_R1,
    UC_ARM_REG_R2,
    UC_ARM_REG_R3,
    UC_ARM_REG_SP,
    UC_ARM_REG_LR,
    UC_ARM_REG_PC,
)

if not __debug__:
    raise RuntimeError("HARDWARE DIAG checks require assertions. Disable -O and PYTHONOPTIMIZE.")

ROOT = Path(__file__).resolve().parents[1]
EXE = ROOT / "build/card/GZHD999989/AUTORUN.EXE"

R = [UC_ARM_REG_R0, UC_ARM_REG_R1, UC_ARM_REG_R2, UC_ARM_REG_R3]


class Guest:
    def __init__(self, path, ordinals=None):
        self.u = Uc(UC_ARCH_ARM, UC_MODE_ARM)
        self.pe = pefile.PE(str(path))
        self.files = {}
        self.handles = {}
        self.next = 100
        self.command = ""
        self.time = 0
        self.error = 0
        self.calls = collections.Counter()
        self.text = []
        self.messages = []
        self.proc = 0
        self.sleeps = 0
        self.created = []
        for s in self.pe.sections:
            a = self.pe.OPTIONAL_HEADER.ImageBase + s.VirtualAddress
            n = (max(s.Misc_VirtualSize, s.SizeOfRawData) + 4095) & ~4095
            self.u.mem_map(a, n)
            self.u.mem_write(a, s.get_data())
        self.u.mem_map(0x70000000, 0x10000)
        self.u.mem_map(0x800000, 0x10000)
        self.u.reg_write(UC_ARM_REG_SP, 0x80FFF0)
        self.u.reg_write(UC_ARM_REG_LR, 0x7000FFF0)
        self.apis = {}
        for d in self.pe.DIRECTORY_ENTRY_IMPORT:
            for i in d.imports:
                a = 0x70000000 + len(self.apis) * 32
                self.apis[a] = i.name.decode() if i.name else ordinals[str(i.ordinal)]
                self.u.mem_write(i.address, struct.pack("<I", a))
                self.u.mem_write(a, b"\x1e\xff\x2f\xe1")
        self.u.hook_add(UC_HOOK_CODE, self.hook, begin=0x70000000, end=0x7000FFFF)

    def arg(self, n):
        return (
            self.u.reg_read(R[n])
            if n < 4
            else self.word(self.u.reg_read(UC_ARM_REG_SP) + 4 * (n - 4))
        )

    def word(self, p):
        return struct.unpack("<I", self.u.mem_read(p, 4))[0]

    def put(self, p, v):
        self.u.mem_write(p, struct.pack("<I", v & 0xFFFFFFFF))

    def wide(self, p):
        b = bytearray()
        while p and self.u.mem_read(p, 2) != b"\0\0":
            b.extend(self.u.mem_read(p, 2))
            p += 2
        return b.decode("utf-16le")

    def hook(self, u, a, size, data):
        if a == 0x7000FFF0:
            self.exit = self.arg(0)
            u.emu_stop()
            return
        name = self.apis[a]
        self.calls[name] += 1
        v = 1
        high = None
        if name == "GetCommandLineW":
            u.mem_write(0x7000F000, self.command.encode("utf-16le") + b"\0\0")
            v = 0x7000F000
        elif name == "GetTickCount":
            self.time += 250
            v = self.time
        elif name == "GetLastError":
            v = self.error
        elif name == "SetLastError":
            self.error = self.arg(0)
        elif name == "CreateFileW":
            p = self.wide(self.arg(0))
            disp = self.arg(4)
            if disp == 3 and p not in self.files:
                v = 0xFFFFFFFF
            else:
                if disp == 2 or p not in self.files:
                    self.files[p] = bytearray()
                v = self.next
                self.next += 1
                self.handles[v] = [p, 0]
        elif name == "CloseHandle":
            self.handles.pop(self.arg(0), None)
        elif name == "SetFilePointer":
            h = self.handles[self.arg(0)]
            off = self.arg(1)
            origin = self.arg(3)
            h[1] = (len(self.files[h[0]]) if origin == 2 else h[1] if origin == 1 else 0) + off
            v = h[1]
        elif name in ("ReadFile", "WriteFile"):
            h = self.handles[self.arg(0)]
            p = self.arg(1)
            n = self.arg(2)
            b = self.files[h[0]]
            if name == "ReadFile":
                chunk = bytes(b[h[1] : h[1] + n])
                n = len(chunk)
                u.mem_write(p, chunk) if n else None
            else:
                chunk = bytes(u.mem_read(p, n))
                end = h[1] + n
                if end > len(b):
                    b.extend(b"\0" * (end - len(b)))
                b[h[1] : end] = chunk
            h[1] += n
            self.put(self.arg(3), n)
        elif name in ("__rt_udiv", "__rt_sdiv"):
            d, n = self.arg(0), self.arg(1)
            if name == "__rt_sdiv":
                d = d - (1 << 32) if d >> 31 else d
                n = n - (1 << 32) if n >> 31 else n
            v = abs(n) // abs(d) if d else 0
            if (n < 0) != (d < 0):
                v = -v
            high = (n - v * d) & 0xFFFFFFFF if d else 0
            v &= 0xFFFFFFFF
        elif name in ("__ll_mul", "__rt_udiv64by64", "__rt_sdiv64by64"):
            x = self.arg(0) | (self.arg(1) << 32)
            y = self.arg(2) | (self.arg(3) << 32)
            if name == "__ll_mul":
                value = x * y
            else:
                if name == "__rt_sdiv64by64":
                    x = x - (1 << 64) if x >> 63 else x
                    y = y - (1 << 64) if y >> 63 else y
                value = abs(x) // abs(y) if y else 0
                if (x < 0) != (y < 0):
                    value = -value
            value &= (1 << 64) - 1
            v = value & 0xFFFFFFFF
            high = value >> 32
        elif name in (
            "sqrtf",
            "__itos",
            "__stoi",
            "__stod",
            "__dtos",
            "sqrt",
            "__addd",
            "__muld",
            "__divd",
        ):
            f32 = lambda n: struct.unpack("<f", struct.pack("<I", n))[0]
            f64 = lambda n: struct.unpack("<d", struct.pack("<Q", n))[0]
            bits32 = lambda x: struct.unpack("<I", struct.pack("<f", x))[0]
            bits64 = lambda x: struct.unpack("<Q", struct.pack("<d", x))[0]
            a = self.arg(0)
            wide = a | (self.arg(1) << 32)
            if name == "sqrtf":
                v = bits32(math.sqrt(f32(a)))
            elif name == "__itos":
                v = bits32(a - (1 << 32) if a >> 31 else a)
            elif name == "__stoi":
                v = int(f32(a)) & 0xFFFFFFFF
            elif name == "__dtos":
                v = bits32(f64(wide))
            else:
                if name == "__stod":
                    value = bits64(f32(a))
                elif name == "sqrt":
                    value = bits64(math.sqrt(f64(wide)))
                else:
                    x = f64(wide)
                    y = f64(self.arg(2) | (self.arg(3) << 32))
                    value = bits64(
                        x + y if name == "__addd" else x * y if name == "__muld" else x / y
                    )
                v = value & 0xFFFFFFFF
                high = value >> 32
        elif name in ("__adds", "__muls", "__divs", "__subs", "__lts", "__nes"):
            f = lambda x: struct.unpack("<f", struct.pack("<I", x))[0]
            x, y = f(self.arg(0)), f(self.arg(1))
            v = struct.unpack(
                "<I",
                struct.pack(
                    "<f",
                    (
                        x + y
                        if name == "__adds"
                        else (
                            x * y
                            if name == "__muls"
                            else (
                                x - y
                                if name == "__subs"
                                else (
                                    x / y
                                    if name == "__divs"
                                    else float(x < y) if name == "__lts" else float(x != y)
                                )
                            )
                        )
                    ),
                ),
            )[0]
            if name in ("__lts", "__nes"):
                v = int(x < y) if name == "__lts" else int(x != y)
        elif name == "RegisterClassW":
            self.proc = self.word(self.arg(0) + 4)
        elif name == "CreateWindowExW":
            v = 0xDEAD0001
        elif name == "TextOutW":
            self.text.append(self.wide(self.arg(3))[: self.arg(4)])
        elif name == "PeekMessageW":
            if self.messages:
                vk = self.messages.pop(0)
                u.mem_write(self.arg(0), struct.pack("<7I", 0xDEAD0001, 0x100, vk, 0, 0, 0, 0))
                v = 1
            else:
                v = 0
        elif name == "DispatchMessageW":
            p = self.arg(0)
            args = struct.unpack("<4I", u.mem_read(p, 16))
            for r, x in zip(R, args):
                u.reg_write(r, x)
            u.reg_write(UC_ARM_REG_PC, self.proc)
            return
        elif name == "CreateThread":
            self.created.append(("thread", self.arg(2), self.arg(3)))
            self.put(self.arg(5), 502)
            self.child = 0
            v = 500
        elif name == "CreateProcessW":
            self.created.append(self.wide(self.arg(0)))
            u.mem_write(self.arg(9), struct.pack("<4I", 500, 501, 502, 503))
            self.child = 0
        elif name == "WaitForSingleObject":
            self.child += 1
            v = 0 if self.child > 1 else 258
        elif name in ("GetExitCodeProcess", "GetExitCodeThread"):
            self.put(self.arg(1), 0)
        elif name == "Sleep":
            self.sleeps += 1
            if getattr(self, "ui", False):
                if self.sleeps == 1:
                    self.messages = [40] * 9 + [13]
                if self.sleeps == 8:
                    u.emu_stop()
        elif name in ("TranslateMessage", "DefWindowProcW"):
            v = 0
        elif name not in (
            "PatBlt",
            "GetDC",
            "ReleaseDC",
            "SelectObject",
            "SetBkMode",
            "SetTextColor",
            "ValidateRect",
            "CreateFontIndirectW",
            "GetStockObject",
            "ShowWindow",
            "SetFocus",
            "TerminateProcess",
            "DestroyWindow",
            "PostQuitMessage",
        ):
            raise AssertionError("Unexpected API " + name)
        if high is not None:
            u.reg_write(UC_ARM_REG_R1, high)
        u.reg_write(UC_ARM_REG_R0, v)
        u.reg_write(UC_ARM_REG_PC, u.reg_read(UC_ARM_REG_LR))

    def run(self):
        self.u.mem_write(0x7000D000, self.command.encode("utf-16le") + b"\0\0")
        for r, v in zip(R, [0x10000, 0, 0x7000D000, 1]):
            self.u.reg_write(r, v)
        self.u.emu_start(
            self.pe.OPTIONAL_HEADER.ImageBase + self.pe.OPTIONAL_HEADER.AddressOfEntryPoint,
            0,
            timeout=20000000,
        )
