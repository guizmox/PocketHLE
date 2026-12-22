#!/usr/bin/env python3
"""Compare the source signatures of PocketHLE's static NativeBridge methods."""
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]
KOTLIN = Path("frontends/pocket-android/app/src/main/java/com/pockethle/app/NativeBridge.kt")
RUST = Path("frontends/pocket-android-jni/src")
PREFIX = "Java_com_pockethle_app_NativeBridge_"
# Separate argument and return representations. Rust JNI wrappers are
# borrowed inputs, while arrays and strings are returned as raw JNI handles.
INPUT = {
    "String": "JString",
    "Int": "jint",
    "Long": "jlong",
    "Boolean": "jboolean",
    "Float": "jfloat",
    "ByteArray": "JByteArray",
    "Array<ByteArray>": "JObjectArray",
    "Any": "JObject",
    "ShortArray": "JShortArray",
}
OUTPUT = {
    **INPUT,
    "String": "jstring",
    "ByteArray": "jbyteArray",
    "ShortArray": "jshortArray",
    "Unit": "()",
    "Any": "jobject",
}


def clean(text):
    return re.sub(r"/\*.*?\*/|//[^\n]*", "", text, flags=re.S)


def parameters(args):
    for item in args.split(","):
        if item.strip():
            yield item.split(":", 1)[1].split("=", 1)[0].strip()


def rust_type(name):
    return re.sub(r"<'\w+>", "", name).split("::")[-1]


def signatures(text, kotlin):
    text = clean(text)
    if kotlin:
        declaration = r"@JvmStatic\s+external\s+fun\s+(\w+)\s*\(([^)]*)\)(?:\s*:\s*(\w+\??))?"
        expected = len(re.findall(r"\bexternal\s+fun\b", text))
    else:
        declaration = (
            r'#\[no_mangle\]\s*pub\s+extern\s+"system"\s+fn\s+'
            + PREFIX
            + r"(\w+)(?:<\s*'\w+\s*,?\s*>)?\s*\(([^)]*)\)\s*(?:->\s*([\w:]+|\(\)))?\s*\{"
        )
        expected = len(re.findall(r"\bfn\s+" + PREFIX, text))
    result = {}
    for name, args, ret in re.findall(declaration, text):
        if name in result:
            raise ValueError(f"Duplicate or overloaded method {name}")
        if kotlin:
            inputs = tuple(INPUT[t.rstrip("?")] for t in parameters(args))
            output = OUTPUT[(ret or "Unit").rstrip("?")]
        else:
            inputs = tuple(map(rust_type, parameters(args)))
            if inputs[:2] != ("JNIEnv", "JClass"):
                raise ValueError(f"{name} requires JNIEnv and JClass")
            inputs = inputs[2:]
            output = rust_type(ret or "()")
        result[name] = (inputs, output)
    if not result or len(result) != expected:
        raise ValueError(
            f"Unrecognized {'Kotlin' if kotlin else 'Rust'} declaration or missing static export ({len(result)}/{expected})"
        )
    return result


def check(kotlin, rust):
    wanted = signatures(kotlin, True)
    found = signatures(rust, False)
    errors = [
        f"{name}: expected {wanted.get(name)}, found {found.get(name)}"
        for name in sorted(wanted.keys() | found.keys())
        if wanted.get(name) != found.get(name)
    ]
    if errors:
        raise ValueError("\n".join(errors))
    return len(wanted)


if __name__ == "__main__":
    try:
        kotlin = (ROOT / KOTLIN).read_text(encoding="utf-8")
        rust = "\n".join(p.read_text(encoding="utf-8") for p in sorted((ROOT / RUST).rglob("*.rs")))
        print(f"Verified {check(kotlin,rust)} NativeBridge signatures.")
    except (OSError, ValueError, KeyError, IndexError) as error:
        sys.exit(f"NativeBridge verification failed: {error}")
