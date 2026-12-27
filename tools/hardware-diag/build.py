#!/usr/bin/env python3
"""Build HARDWARE DIAG and its private regression fixtures (Clang/LLD, no SDK)."""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import zipfile

from verify import CARD, verify, verify_sd, verify_pocketpc

ROOT = Path(__file__).resolve().parent
SUITES = {'ram': 'GZRT999999', 'vfs': 'GZVT999998', 'timing': 'GZTT999995',
          'camera': 'GZCT999997', 'gps': 'GZGP999994', 'network': 'GZNT999993',
          'vibration': 'GZVB999990', 'bluetooth': 'GZBT999996'}
spec = importlib.util.spec_from_file_location('pe_builder', ROOT / 'suites/ram/build.py')
b = importlib.util.module_from_spec(spec)
spec.loader.exec_module(b)
SIG = dict(b.SIGNATURES)
SIG.update({
    'QueryPerformanceCounter': ('unsigned int', 'unsigned long long*'),
    'QueryPerformanceFrequency': ('unsigned int', 'unsigned long long*'),
    'GetVersionExW': ('unsigned int', 'void*'),
    'GetSystemInfo': ('void', 'void*'),
    'GetModuleHandleW': ('unsigned int', 'const unsigned short*'),
    'ExtTextOutW': ('unsigned int', 'unsigned int,int,int,unsigned int,void*,const unsigned short*,unsigned int,void*'),
    'RegisterClassW': ('unsigned int', 'void*'),
    'CreateWindowExW': ('unsigned int', 'unsigned int,const unsigned short*,const unsigned short*,unsigned int,int,int,int,int,unsigned int,unsigned int,unsigned int,void*'),
    'DefWindowProcW': ('unsigned int', 'unsigned int,unsigned int,unsigned int,unsigned int'),
    'ShowWindow': ('unsigned int', 'unsigned int,unsigned int'),
    'SetFocus': ('unsigned int', 'unsigned int'),
    'PostQuitMessage': ('void', 'unsigned int'),
    'DestroyWindow': ('unsigned int', 'unsigned int'),
    'PeekMessageW': ('unsigned int', 'void*,unsigned int,unsigned int,unsigned int,unsigned int'),
    'TranslateMessage': ('unsigned int', 'void*'),
    'DispatchMessageW': ('unsigned int', 'void*'),
    'GetDC': ('unsigned int', 'unsigned int'),
    'ReleaseDC': ('unsigned int', 'unsigned int,unsigned int'),
    'ValidateRect': ('unsigned int', 'unsigned int,void*'),
    'TextOutW': ('unsigned int', 'unsigned int,int,int,const unsigned short*,int'),
    'PatBlt': ('unsigned int', 'unsigned int,int,int,int,int,unsigned int'),
    'SelectObject': ('unsigned int', 'unsigned int,unsigned int'),
    'SetBkMode': ('unsigned int', 'unsigned int,int'),
    'SetTextColor': ('unsigned int', 'unsigned int,unsigned int'),
    'CreateFontIndirectW': ('unsigned int', 'void*'),
    'GetStockObject': ('unsigned int', 'int'),
    'GetTickCount': ('unsigned int', 'void'),
    '__rt_udiv': ('unsigned int', 'unsigned int,unsigned int'),
    '__adds': ('unsigned int', 'unsigned int,unsigned int'),
    '__subs': ('unsigned int', 'unsigned int,unsigned int'),
    '__lts': ('unsigned int', 'unsigned int,unsigned int'),
    '__nes': ('unsigned int', 'unsigned int,unsigned int'),
    '__muls': ('unsigned int', 'unsigned int,unsigned int'),
    # Bit-level WinCE runtime ABIs: 64-bit results occupy r0:r1.
    '__rt_sdiv': ('unsigned long long', 'unsigned int,unsigned int'),
    '__ll_mul': ('unsigned long long', 'unsigned long long,unsigned long long'),
    '__rt_udiv64by64': ('unsigned long long', 'unsigned long long,unsigned long long'),
    '__rt_sdiv64by64': ('unsigned long long', 'unsigned long long,unsigned long long'),
    '__divs': ('unsigned int', 'unsigned int,unsigned int'),
    'sqrtf': ('unsigned int', 'unsigned int'),
    '__itos': ('unsigned int', 'int'),
    '__stoi': ('unsigned int', 'unsigned int'),
    '__stod': ('unsigned long long', 'unsigned int'),
    '__dtos': ('unsigned int', 'unsigned long long'),
    '__addd': ('unsigned long long', 'unsigned long long,unsigned long long'),
    '__muld': ('unsigned long long', 'unsigned long long,unsigned long long'),
    '__divd': ('unsigned long long', 'unsigned long long,unsigned long long'),
    'sqrt': ('unsigned long long', 'unsigned long long'),
})
SIG.update({'memcpy': ('void*', 'void*,const void*,unsigned int'),
            'memset': ('void*', 'void*,int,unsigned int')})
COMMON = ['CreateFileW', 'ReadFile', 'WriteFile', 'CloseHandle', 'SetFilePointer',
          'GetLastError', 'SetLastError', 'GetTickCount', 'Sleep']
WINDOW = ['RegisterClassW', 'CreateWindowExW', 'DefWindowProcW', 'ShowWindow',
          'SetFocus', 'PostQuitMessage', 'DestroyWindow', 'PeekMessageW',
          'TranslateMessage', 'DispatchMessageW']


PROFILE = dict(profile='profile.c', profile_memory='profile_memory.c',
               profile_gpu='profile_gpu.c', profile_integer='benchmark.c',
               profile_floating='benchmark.c')
SD_APIS = """CreateMutexW
QueryPerformanceCounter QueryPerformanceFrequency GetLastError GetTickCount Sleep GetSystemInfo GetVersionExW GlobalMemoryStatus
GetModuleHandleW RegisterClassW CreateWindowExW ShowWindow SetFocus DestroyWindow
DefWindowProcW PostQuitMessage PeekMessageW DispatchMessageW ValidateRect GetDC ReleaseDC
SelectObject GetStockObject PatBlt SetBkMode SetTextColor ExtTextOutW
CreateFileW WriteFile CloseHandle VirtualAlloc VirtualFree memcpy memset
LoadLibraryW GetProcAddressA FreeLibrary __rt_udiv __rt_sdiv __rt_udiv64by64
__rt_sdiv64by64 __adds __subs __muls __divs __lts __nes __itos __stoi __stod __dtos
__addd __muld __divd sqrt sqrtf""".split()


def compile_integrated(args, card, *, device=None):
    """Link the integrated diagnostic or a standalone ARM benchmark."""
    import struct
    sd = device is not None
    pocket = device == 'pocketpc'
    work = args.work / (device + '-build' if sd else 'integrated')
    work.mkdir(parents=True, exist_ok=True)
    modules = {}
    for suite in SUITES:
        spec = importlib.util.spec_from_file_location('hd_' + suite, ROOT / 'suites' / suite / 'build.py')
        module = importlib.util.module_from_spec(spec)
        # VFS's helper import and RAM's build dependencies use their local folder.
        sys.path.insert(0, str(ROOT / 'suites/ram'))
        spec.loader.exec_module(module)
        modules[suite] = module
    core_names = list(dict.fromkeys(list(SIG) + ['CreateThread', 'GetExitCodeThread']))
    dlls = {'coredll.dll': core_names}
    for module in modules.values():
        groups = getattr(module, 'DLLS', {'coredll.dll': getattr(module, 'NAMES', [])})
        for dll, names in groups.items():
            target = dlls.setdefault(dll, [])
            for api in names:
                if api not in target: target.append(api)
    ram_names = __import__('json').loads((ROOT / 'suites/ram/src/imports.json').read_text())
    vfs_names = __import__('json').loads((ROOT / 'suites/vfs/src/imports.json').read_text())
    for api in ram_names + vfs_names:
        if api not in core_names: core_names.append(api)
    signatures = dict(SIG)
    for module in modules.values():
        signatures.update(getattr(module, 'SIG', {}))
        signatures.update(getattr(module, 'ADDITIONAL', {}))
    if sd:
        signatures['EventModify'] = ('unsigned int', 'unsigned int,unsigned int')
        table = ROOT.parents[1] / 'crates/pocket-winceapi/data/coredll-ordinals.json'
        ordinals = {v: int(k) for k, v in json.loads(table.read_text())['ordinals'].items() if k.isdigit()}
        apis = SD_APIS.copy()
        if pocket:
            signatures['GetSystemMetrics'] = ('int', 'int')
            signatures['SystemIdleTimerReset'] = ('void', 'void')
            apis += ['GetSystemMetrics', 'GetModuleFileNameW', 'SystemIdleTimerReset']
        else:
            apis += ['RegisterWindowMessageW', 'CreateEventW', 'EventModify']
        dlls = {'coredll.dll': apis}
    # One PE import table, at a fixed address outside the linked code/data.
    import_rva = 0xc0000 if sd else 0x180000
    data = bytearray(0x4000)
    cursor, iat, ilt, dllname = 0x2000, 0x200, 0x1000, 0x80
    addresses = {}
    for group, (dll, names) in enumerate(dlls.items()):
        data[group*20:group*20+20] = struct.pack('<IIIII', import_rva+ilt, 0, 0, import_rva+dllname, import_rva+iat)
        raw = dll.encode() + b'\0'
        data[dllname:dllname+len(raw)] = raw
        dllname += len(raw)
        for api in names:
            if api not in signatures: raise ValueError('No signature: ' + api)
            if sd:
                ptr = b.U32(0x80000000 | ordinals[api])
                data[iat:iat+4] = data[ilt:ilt+4] = ptr
                addresses[api] = 0x10000 + import_rva + iat
                iat += 4
                ilt += 4
                continue
            raw = b.U16(0) + api.encode() + b'\0'
            data[cursor:cursor+len(raw)] = raw
            data[iat:iat+4] = b.U32(import_rva+cursor)
            data[ilt:ilt+4] = b.U32(import_rva+cursor)
            addresses[api] = 0x10000 + import_rva + iat
            iat += 4; ilt += 4; cursor = b.align(cursor+len(raw), 2)
        iat += 4; ilt += 4
    if dllname >= 0x200 or iat >= 0x1000 or ilt >= 0x2000 or cursor > len(data):
        raise ValueError('Unified import table overflow')
    header = '#ifndef HARDWARE_IMPORTS_H\n#define HARDWARE_IMPORTS_H\n'
    for api, address in addresses.items():
        ret, params = signatures[api]
        macro_name = {'memcpy': 'WinCeMemcpy', 'memset': 'WinCeMemset'}.get(api, api)
        header += f'#define {macro_name} (*({ret} (**)({params}))0x{address:08x}u)\n'
        if api == '__rt_udiv':
            header += f'#define divide_with_remainder (*(unsigned long long (**)({params}))0x{address:08x}u)\n'
    (work / 'imports.h').write_text(header + '\n#endif\n')
    files = {'launcher': ROOT/'src/hardware_diag.c', 'integrated': ROOT/'src/integrated.c',
             'gles': ROOT/'src/gles_info.c', 'integer': ROOT/'src/benchmark.c',
             'floating': ROOT/'src/benchmark.c', 'glesbench': ROOT/'src/gles_benchmark.c',
             'memory': ROOT/'src/memory_benchmark.c',
             'proctest': ROOT/'suites/ram/src/proctest.c',
             'procworker': ROOT/'suites/ram/src/procworker.c',
             'vfsworker': ROOT/'suites/vfs/src/vfstest.c'}
    for suite in SUITES:
        files[suite] = ROOT/'suites'/suite/'src'/({'ram':'ramtest','vfs':'vfstest','timing':'timetest','camera':'camtest','gps':'gpstest','network':'nettest','vibration':'vibtest','bluetooth':'bttest'}[suite]+'.c')
    if sd:
        files = {'startup': ROOT/'src/sd_start.c'}
    files.update({k: ROOT/'src'/v for k, v in PROFILE.items()})
    sources = sorted(set(PROFILE.values()) | {'cpu_benchmark_cases.h','gles_workloads.h','profile.h'})
    revision = hashlib.sha256(b''.join((ROOT/'src'/f).read_bytes() for f in sources)).hexdigest()[:16]
    objects = []
    for name, source in files.items():
        obj = work / (name + '.o')
        defines = ['-DHARDWARE_DIAG', '-DHARDWARE_DIAG_MONOLITHIC']
        if name in PROFILE or name == 'startup':
            defines = ['-Wall', '-Wextra', '-Werror', f'-DPROFILE_BUILD="{revision}"']
            if sd:
                defines.append('-DPROFILE_SD')
            if pocket:
                defines.append('-DPROFILE_POCKETPC')
            if name in ('profile_integer','profile_floating'):
                defines.append('-DPROFILE_CPU')
            if name == 'profile_floating':
                defines.append('-DFLOATING')
        elif name not in ('launcher', 'integrated'):
            defines += ['-Dentry=diag_'+name+'_entry', '-include', str(ROOT/'src/diag_client.h'),
                        '-include', str(ROOT/'src/monolithic.h')]
            for helper in ('__aeabi_memclr', '__aeabi_memclr4', '__aeabi_memclr8', 'memcpy', 'memset'):
                defines.append('-D'+helper+'=diag_'+name+'_'+helper)
        elif name == 'launcher':
            defines += ['-D__aeabi_memclr4=diag_launcher_memclr4']
        if name == 'ram': defines += ['-DHARDWARE_DIAG_RAM']
        if name == 'vfsworker': defines += ['-DWORKER']
        if name == 'integer': defines += ['-DINT_EXPECTED=0xef7a1aa1u']
        if name == 'floating': defines += ['-DFLOATING', '-DFLOAT_EXPECTED=0x457bc037u']
        subprocess.run([args.clang, '--target=armv4t-none-eabi', '-marm', '-mfloat-abi=soft',
                        '-ffreestanding', '-fno-builtin', '-fshort-wchar', '-fno-stack-protector',
                        '-fno-unwind-tables', '-fno-asynchronous-unwind-tables', '-O1',
                        '-I', str(work), *defines, '-c', str(source), '-o', str(obj)], check=True)
        objects.append(obj)
    reset_suites = [] if sd else list(SUITES) + ['gles','integer','floating','glesbench','memory']
    # Per-suite zero-initialized globals are isolated and reset on each run.
    # Do not silently discard future nonzero mutable initializers.
    for name in reset_suites:
        blob = (work/(name+'.o')).read_bytes()
        shoff = struct.unpack_from('<I',blob,32)[0]
        shsize, shnum, shstr = struct.unpack_from('<HHH',blob,46)
        sections = [struct.unpack_from('<IIIIIIIIII',blob,shoff+i*shsize) for i in range(shnum)]
        names = sections[shstr]; strings = blob[names[4]:names[4]+names[5]]
        for section in sections:
            end = strings.find(b'\0',section[0]); label = strings[section[0]:end]
            if label.startswith(b'.data') and section[5]:
                raise ValueError(name+': initialized writable globals need an explicit reset policy')
    script = 'ENTRY(entry)\nSECTIONS { . = 0x11000; .image : { __image_start = .; *(.text.entry) *(.text*) *(.rodata*) *(.data*)\n'
    for name in reset_suites:
        script += f'. = ALIGN(4); diag_{name}_bss_start = .; "{(work/(name+".o")).as_posix()}"(.bss* COMMON) diag_{name}_bss_end = .;\n'
    script += '*((.bss*)) *(COMMON) __image_end = .; } /DISCARD/ : { *(.ARM.exidx*) *(.ARM.extab*) *(.comment*) *(.note*) } }\n'
    # LLD's input section syntax, without a nested wildcard group.
    script = script.replace('*((.bss*))', '*(.bss*)')
    (work/'image.ld').write_text(script)
    common = [args.lld, '-m', 'armelf', '-T', str(work/'image.ld'), *(obj.as_posix() for obj in objects)]
    subprocess.run([*common, '-o', str(work/'image.elf')], check=True)
    subprocess.run([*common, '--oformat=binary', '-o', str(work/'image.bin')], check=True)
    code = (work/'image.bin').read_bytes(); syms = b.symbols(work/'image.elf')
    if len(code) >= import_rva-0x1000: raise ValueError('Integrated image overlaps imports')
    if sd:
        # WM5 targets native pixels. Keep the console image at CE 4.20.
        pdata = b.U32(syms['entry']) + b.U32(0x40000100)
        b.pe(card/('HardwareDiag.exe' if pocket else 'AUTORUN.EXE'), 0x10000, syms['entry']-0x10000,
             [('.image',0x1000,b.align(len(code),4096),code,0xe0000060),
              ('.idata',import_rva,len(data),bytes(data),0xc0000040),
              ('.pdata',import_rva+len(data),8,pdata,0x40000040)],
             {1:(import_rva,40),12:(import_rva+0x200,iat-0x200),
              3:(import_rva+len(data),8)}, ce_version=(5,0) if pocket else (4,20))
        return
    b.pe(card/'AUTORUN.EXE', 0x10000, syms['entry']-0x10000,
         [('.image',0x1000,b.align(len(code),4096),code,0xe0000060),
          ('.idata',import_rva,len(data),bytes(data),0xc0000040)],
         {1:(import_rva,20*(len(dlls)+1)),12:(import_rva+0x200,iat-0x200)})


def publish_card(card, out, *, device=None):
    """Keep the previous archive if validation fails or only timestamps changed."""
    validate = {None: verify, 'gizmondo': verify_sd, 'pocketpc': verify_pocketpc}[device]
    out.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=out.parent) as tmp:
        staged = Path(tmp) / out.name
        with zipfile.ZipFile(staged, 'w') as archive:
            for file in sorted(card.rglob('*')):
                if file.is_file():
                    entry = zipfile.ZipInfo(file.relative_to(card if device else card.parent).as_posix())
                    entry.create_system = 3
                    entry.external_attr = 0o100644 << 16
                    archive.writestr(entry, file.read_bytes(), compress_type=zipfile.ZIP_DEFLATED)
        contents = validate(staged)
        if out.is_file():
            try:
                if validate(out) == contents:
                    return
            except (ValueError, zipfile.BadZipFile):
                pass  # Replace a damaged old archive with the validated build.
        staged.replace(out)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--clang', default=os.environ.get('CLANG', 'clang'))
    parser.add_argument('--lld', default=os.environ.get('LLD', 'ld.lld'))
    parser.add_argument('--work', type=Path, default=ROOT / 'build')
    args = parser.parse_args()
    args.work = args.work.resolve()
    card = args.work / 'card' / CARD
    if card.exists():
        shutil.rmtree(card)
    card.mkdir(parents=True)
    env = dict(os.environ, HARDWARE_DIAG_LIVE='1')
    # The suites are private fixtures, not separate downloadable applications.
    # Keep their native binaries for existing integration tests after relocation.
    for suite, old_card in SUITES.items():
        folder = ROOT / 'suites' / suite
        subprocess.run([sys.executable, str(folder / 'build.py'), '--clang', args.clang,
                        '--lld', args.lld, '--work', str(args.work / suite)], env=env, check=True)
        dest = card / suite
        dest.mkdir()
        for file in sorted((folder / 'dist' / old_card).iterdir()):
            # Only real loading/process-test fixtures accompany the ONE EXE.
            if file.is_file() and (file.suffix.lower() in ('.dll', '.bin') or file.name=='badproc.exe'):
                shutil.copyfile(file, dest / ('badproc.bin' if file.name=='badproc.exe' else file.name))
    compile_integrated(args, card)
    (card / CARD).write_bytes(b.U32(999989))
    out = ROOT / 'dist' / 'HARDWARE-DIAG.zip'
    publish_card(card, out)
    print(out)
    for device, directory, suffix in (('gizmondo', 'sd', 'SD'), ('pocketpc', 'pocketpc', 'PocketPC')):
        folder = args.work / directory
        folder.mkdir(exist_ok=True)
        compile_integrated(args, folder, device=device)
        archive = out.with_name(f'HARDWARE-DIAG-{suffix}.zip')
        publish_card(folder, archive, device=device)
        print(archive)


if __name__ == '__main__':
    main()
