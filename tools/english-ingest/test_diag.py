import importlib.util
import os
import pathlib
import subprocess
import sys
import tarfile
import tempfile
import unittest


_HERE = pathlib.Path(__file__).resolve().parent
_TOOL = _HERE / "english_ingest.py"


def _load_module():
    spec = importlib.util.spec_from_file_location("english_ingest", str(_TOOL))
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def _scrubbed_env(diag_dir):
    env = dict(os.environ)
    env.pop("PYTHONPATH", None)
    env["CODETOPO_DIAG_DIR"] = str(diag_dir)
    return env


class RedactTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mod = _load_module()

    def test_email(self):
        self.assertEqual(
            self.mod.redact("contact someone@example.com now"),
            "contact <redacted:email> now",
        )

    def test_prefix_secret(self):
        tok = "sk_live_" + "A" * 20
        self.assertEqual(self.mod.redact("key " + tok), "key <redacted:secret>")

    def test_hex_31_stays(self):
        h = "a" * 31
        self.assertEqual(self.mod.redact(h), h)

    def test_hex_32_redacted(self):
        h = "a" * 32
        self.assertEqual(self.mod.redact(h), "<redacted:hex>")

    def test_unix_path(self):
        self.assertEqual(
            self.mod.redact("at /home/user/file.txt."),
            "at <redacted:path>.",
        )

    def test_windows_path(self):
        self.assertEqual(
            self.mod.redact(r"at C:\Users\me\file.txt"),
            "at <redacted:path>",
        )

    def test_clean_untouched(self):
        s = "the quick brown fox jumps over the lazy dog"
        self.assertEqual(self.mod.redact(s), s)


class LeakScanTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mod = _load_module()

    def test_email_poison_refused(self):
        planted = "".join(["a", "b", "c", "@", "ex", "ample", ".", "com"])
        files = [("sec", "name", ("x " + planted + " y").encode("utf-8"))]
        self.assertIsNotNone(self.mod.leak_scan(files))

    def test_secret_poison_refused(self):
        planted = "".join(["sk_live_", "Z" * 12])
        files = [("sec", "name", ("k=" + planted).encode("utf-8"))]
        self.assertIsNotNone(self.mod.leak_scan(files))

    def test_hex64_poison_refused(self):
        planted = "".join(["f" * 64])
        files = [("sec", "name", planted.encode("utf-8"))]
        self.assertIsNotNone(self.mod.leak_scan(files))

    def test_clean_passes(self):
        files = [("sec", "name", b"nothing sensitive here")]
        self.assertIsNone(self.mod.leak_scan(files))


class SubprocessTests(unittest.TestCase):
    def test_diag_show(self):
        with tempfile.TemporaryDirectory() as td:
            env = _scrubbed_env(td)
            r = subprocess.run(
                [sys.executable, str(_TOOL), "--diag-show"],
                env=env,
                capture_output=True,
                text=True,
            )
            self.assertEqual(r.returncode, 0, msg=r.stderr)
            self.assertIn("diag dir:", r.stdout)

    def test_diag_bundle_inventory(self):
        with tempfile.TemporaryDirectory() as td:
            env = _scrubbed_env(td)
            out = pathlib.Path(td) / "bundle.tar.gz"
            r = subprocess.run(
                [sys.executable, str(_TOOL), "--diag-bundle", "--bundle-out", str(out)],
                env=env,
                capture_output=True,
                text=True,
            )
            self.assertEqual(r.returncode, 0, msg=r.stderr)
            self.assertTrue(out.exists())
            with tarfile.open(str(out), "r:gz") as tf:
                names = set(tf.getnames())
            expected = {
                "manifest.json",
                "versions.json",
                "state.json",
                "config-state.json",
                "README.txt",
            }
            self.assertTrue(expected.issubset(names), msg="bundle inventory missing")

    def test_collect_bundle_redacts_planted_log(self):
        mod = _load_module()
        with tempfile.TemporaryDirectory() as td:
            env_backup = dict(os.environ)
            try:
                os.environ["CODETOPO_DIAG_DIR"] = td
                logdir = pathlib.Path(td) / "logs"
                logdir.mkdir(parents=True, exist_ok=True)
                logpath = logdir / (mod.SURFACE + ".log")
                planted = "".join(["se", "cret", "@", "ex", "ample", ".", "com"])
                logpath.write_text("line " + planted + "\n", encoding="utf-8")
                out = pathlib.Path(td) / "b.tar.gz"
                p = mod.collect_bundle(str(out), state={"surface": mod.SURFACE})
                self.assertTrue(pathlib.Path(p).exists())
                with tarfile.open(str(p), "r:gz") as tf:
                    for m in tf.getmembers():
                        fh = tf.extractfile(m)
                        if fh is None:
                            continue
                        data = fh.read()
                        self.assertNotIn(
                            planted.encode("utf-8"),
                            data,
                            msg="planted value leaked into bundle",
                        )
            finally:
                os.environ.clear()
                os.environ.update(env_backup)


if __name__ == "__main__":
    unittest.main()
