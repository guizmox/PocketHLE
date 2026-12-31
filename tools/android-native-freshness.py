#!/usr/bin/env python3
"""Reject APK builds that would reuse native libraries from another source tree."""
import hashlib
import json
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parent.parent
STAMP = ROOT / 'target/android-native-build.json'


# Include data compiled by include_str!/include_bytes! and patched native code.
# The APK-only frontend assets are checked against the finished ZIP separately.
SOURCE_DIRS = (
    'crates', 'frontends/pocket-android-jni', 'frontends/shared-assets/essentials', 'build-support',
    'vendor/unicorn-engine-sys', 'vendor/grovedb-bincode', 'vendor/newtua-nsis',
    'vendor/rmp3', 'vendor/paste-compat', 'vendor/cab',
)
TEXT = {'.rs', '.toml', '.lock', '.c', '.cpp', '.h', '.cmake', '.inc', '.def',
        '.sh', '.mak', '.py', '.json', '.frag', '.vert', '.glsl', '.glslp'}
SPECIAL = {'CMakeLists.txt', 'configure', 'create_config'}
BINARY = {'.png', '.ttf', '.otf', '.bin', '.xz', '.gz'}


def fingerprint(root=ROOT):
    paths = [root / name for name in ('Cargo.toml', 'Cargo.lock', '.cargo/config.toml')]
    for folder in SOURCE_DIRS:
        for path in (root / folder).rglob('*'):
            if path.name in SPECIAL or path.suffix in TEXT or path.suffix in BINARY:
                if path.is_file() and path.relative_to(root / folder).parts[0] != 'target':
                    paths.append(path)
    paths.extend((root / 'tools').glob('build-*.sh'))
    paths.extend((root / 'third-party/ffmpeg').glob('*.tar.xz'))
    digest = hashlib.sha256()
    for path in sorted(paths, key=lambda p: p.relative_to(root).as_posix()):
        digest.update(path.relative_to(root).as_posix().encode() + b'\0')
        data = path.read_bytes()
        if path.suffix not in BINARY:
            data = data.replace(b'\r\n', b'\n')
        digest.update(hashlib.sha256(data).digest())
    return digest.hexdigest()


def libraries():
    base = ROOT / 'frontends/pocket-android/app/src/main/jniLibs'
    abi = 'arm64-v8a'
    return {abi: hashlib.sha256((base / abi / 'libpockethle_jni.so').read_bytes()).hexdigest()}


def main():
    mode = sys.argv[1]
    if mode == 'invalidate':
        STAMP.unlink(missing_ok=True)
        return
    actual = {'sources': fingerprint(), 'libraries': libraries()}
    if mode == 'record':
        STAMP.parent.mkdir(parents=True, exist_ok=True)
        STAMP.write_text(json.dumps(actual))
    elif mode == 'check':
        if not STAMP.exists() or json.loads(STAMP.read_text()) != actual:
            raise SystemExit('Native libraries are missing or stale. Run bash tools/build-android-native.sh before building the APK.')
    else:
        raise SystemExit('Expected invalidate, record or check')


if __name__ == '__main__':
    try:
        main()
    except (OSError, ValueError) as error:
        raise SystemExit(f'Cannot verify native libraries: {error}. Rebuild the native libraries.')
