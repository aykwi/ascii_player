#!/usr/bin/env python3
"""Проверки публикации без обращения к GitHub."""
import hashlib
import importlib.util
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("release", ROOT / "scripts/publish-release.py")
release = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(release)


class ReleaseChecks(unittest.TestCase):
    def test_main_and_version_tags_have_distinct_release_names(self):
        self.assertEqual(release.release_identity("refs/heads/main", "7", "0.1.0"),
                         ("build-7", "ascii-плеер 0.1.0 · сборка 7", True))
        self.assertEqual(release.release_identity("refs/tags/v1.2.3", "7", "1.2.3"),
                         ("v1.2.3", "ascii-плеер v1.2.3", False))

    def test_other_branches_and_invalid_tags_are_refused(self):
        for ref in ("refs/heads/feature", "refs/pull/1/merge", "refs/tags/v../bad", "refs/tags/vbad"):
            with self.subTest(ref=ref), self.assertRaises(RuntimeError):
                release.release_identity(ref, "7", "0.1.0")

    def test_pull_requests_cannot_publish(self):
        with patch.dict(os.environ, {"GITHUB_EVENT_NAME": "pull_request"}, clear=True), \
                patch("sys.argv", ["publish-release.py", "--artifacts", "."]), \
                patch("subprocess.run", side_effect=AssertionError("GitHub не должен вызываться")), \
                self.assertRaisesRegex(RuntimeError, "тип события"):
            release.main()

    def test_both_platforms_and_their_exact_checksums_are_required(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            for suffix in ("windows-x86_64.zip", "linux-x86_64.tar.gz"):
                archive = directory / f"ascii-player-0.1.0-{suffix}"
                archive.write_bytes(suffix.encode())
                digest = hashlib.sha256(archive.read_bytes()).hexdigest()
                archive.with_suffix(archive.suffix + ".sha256").write_text(f"{digest}  {archive.name}\n")
            assets = release.checked_assets(directory, "0.1.0")
            self.assertEqual(len(assets), 4)
            assets[0].write_bytes("повреждённый архив".encode())
            with self.assertRaisesRegex(RuntimeError, "контрольная сумма"):
                release.checked_assets(directory, "0.1.0")
            assets[0].unlink()
            with self.assertRaisesRegex(RuntimeError, "Не найден архив"):
                release.checked_assets(directory, "0.1.0")


if __name__ == "__main__":
    unittest.main()
