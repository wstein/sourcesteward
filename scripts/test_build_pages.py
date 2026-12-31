"""Documentation staging uses the selected current CLI, never a tracked reference."""
import importlib.util
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True

spec = importlib.util.spec_from_file_location("build_pages", Path(__file__).with_name("build-pages.py"))
pages = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pages)

installer_spec = importlib.util.spec_from_file_location(
    "test_install", Path(__file__).with_name("test_install.py")
)
installer_tests = importlib.util.module_from_spec(installer_spec)
installer_spec.loader.exec_module(installer_tests)
DisabledInstallerTests = installer_tests.DisabledInstallerTests


class ReferenceTests(unittest.TestCase):
    def test_reference_is_generated_by_selected_binary(self):
        with tempfile.TemporaryDirectory() as directory:
            site = Path(directory)
            def generate(args, **kwargs):
                self.assertEqual(args[:3], ["/selected/stw", "dev", "command-reference"])
                self.assertTrue(kwargs["check"])
                Path(args[4]).write_text("# Current command reference\n\nFresh CLI help.\n")
            with patch.object(pages.subprocess, "run", side_effect=generate):
                pages.stage_markdown(site, "/selected/stw")
            self.assertIn("Fresh CLI help.", (site / "content/reference.md").read_text())

    def test_generator_failure_stops_staging(self):
        with tempfile.TemporaryDirectory() as directory:
            with patch.object(pages.subprocess, "run", side_effect=RuntimeError("generator failed")):
                with self.assertRaisesRegex(RuntimeError, "generator failed"):
                    pages.stage_markdown(Path(directory), "/selected/stw")


if __name__ == "__main__":
    unittest.main()
