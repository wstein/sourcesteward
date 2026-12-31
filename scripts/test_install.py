"""The retired public installer must stop before any download or write."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("install.sh")


class DisabledInstallerTests(unittest.TestCase):
    def test_all_invocations_stop_before_external_tools_or_installation(self):
        for args in ([], ["v0.7.0"], ["v0.10.0"], ["bad", "extra"]):
            with self.subTest(args=args), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                bindir = root / "bin"
                bindir.mkdir()
                log = root / "called"
                destination = root / "destination"
                destination.mkdir()
                (destination / "stw").write_text("existing binary\n")
                for name in ("curl", "wget", "git", "mktemp", "mkdir", "tar", "install", "mv", "rm"):
                    tool = bindir / name
                    tool.write_text('#!/bin/sh\nprintf "%s\\n" "$0" >> "$PROBE_LOG"\nexit 97\n')
                    tool.chmod(0o755)
                env = os.environ.copy()
                env.update(PATH=f"{bindir}:/usr/bin:/bin", PROBE_LOG=str(log),
                           STW_INSTALL_DIR=str(destination))
                result = subprocess.run(["/bin/sh", str(SCRIPT), *args], env=env,
                                        text=True, capture_output=True, timeout=10)
                self.assertFalse(log.exists(), log.read_text() if log.exists() else "")
                self.assertEqual(result.returncode, 1)
                self.assertEqual(result.stdout, "")
                self.assertIn("no recommended public release", result.stderr.lower())
                self.assertIn("v0.10.0", result.stderr)
                self.assertEqual((destination / "stw").read_text(), "existing binary\n")


if __name__ == "__main__":
    unittest.main()
