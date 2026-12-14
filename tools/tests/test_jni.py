"""Offline regression checks for the NativeBridge source contract."""

from pathlib import Path
import runpy
import unittest

check = runpy.run_path(str(Path(__file__).resolve().parents[1] / "check-jni.py"))["check"]
KOTLIN = "@JvmStatic external fun poll(data: ByteArray, id: Long = 0): String?"
RUST = """#[no_mangle]
pub extern "system" fn Java_com_pockethle_app_NativeBridge_poll<'local>(
    env: JNIEnv<'local>, _class: JClass<'local>,
    data: jni::objects::JByteArray<'local>, id: jlong,
) -> jstring { }"""


class BridgeTests(unittest.TestCase):
    def test_valid(self):
        self.assertEqual(check(KOTLIN, RUST), 1)
        self.assertEqual(check(KOTLIN, RUST.replace("poll<'local>", "poll<\n 'local,\n>")), 1)
        self.assertEqual(check(KOTLIN.split("):")[0] + ")", RUST.replace("-> jstring", "")), 1)

    def test_invalid_export(self):
        for old, new in (
            ("jstring", "jboolean"),
            ("jlong", "jint"),
            ("JClass", "JObject"),
            ("poll", "other"),
            ("#[no_mangle]", ""),
            ("JByteArray", "jbyteArray"),
        ):
            with self.subTest(old=old), self.assertRaises(ValueError):
                check(KOTLIN, RUST.replace(old, new))

    def test_static_and_unique(self):
        for k, r in (
            (KOTLIN * 2, RUST),
            (KOTLIN, RUST * 2),
            (KOTLIN.replace("@JvmStatic", ""), RUST),
        ):
            with self.assertRaises(ValueError):
                check(k, r)


if __name__ == "__main__":
    unittest.main()
