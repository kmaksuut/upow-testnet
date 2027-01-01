#!/usr/bin/env python3
"""Repository hygiene regression tests (R21).

Prevents duplicate root `RELEASE-NOTES-*.md` files from returning and checks that
core maintained docs and links remain intact.
"""
from __future__ import annotations

import pathlib
import re
import unittest

REPO = pathlib.Path(__file__).resolve().parent.parent


class RepoHygieneTests(unittest.TestCase):
    def test_no_duplicate_root_release_notes(self):
        found = sorted(p.name for p in REPO.glob("RELEASE-NOTES-*.md"))
        self.assertEqual(found, [], f"Duplicate root release notes must not exist: {found}")

    def test_current_license_and_cleanup(self):
        self.assertTrue((REPO / "LICENSE-MIT").is_file())
        for filename in ("LICENSE-APACHE", "DEFENSIVE-CHECKS.md"):
            self.assertFalse((REPO / filename).exists())
        for manifest in ("Cargo.toml", "apps/desktop/src-tauri/Cargo.toml", "apps/android/rust/Cargo.toml"):
            self.assertIn('license = "MIT"', (REPO / manifest).read_text(encoding="utf-8"))

    def test_preserved_governance_files_exist(self):
        for rel in [
            "README.md",
            "GUIDE.md",
            "SECURITY.md",
            "RELEASE-READINESS.md",
            "docs/MAINNET-READINESS-RECORD.md",
            "docs/RELEASE-VERIFICATION-AND-MIGRATION.md",
        ]:
            self.assertTrue((REPO / rel).is_file(), f"Missing required doc: {rel}")

    def test_no_dangling_root_release_note_links_in_docs(self):
        for rel in ["README.md", "GUIDE.md", "SECURITY.md", "docs/MAINNET-READINESS-RECORD.md"]:
            text = (REPO / rel).read_text(encoding="utf-8", errors="replace")
            matches = re.findall(r"RELEASE-NOTES-1\.0\.\d+\.md", text)
            self.assertEqual(matches, [], f"Stale root release-note link in {rel}: {matches}")

    def test_readme_links_github_releases_and_testnet_notice(self):
        readme = (REPO / "README.md").read_text(encoding="utf-8")
        self.assertIn("https://github.com/kmaksuut/upow-testnet/releases", readme)
        self.assertIn("MAINNET", readme.upper())
        self.assertIn("NO-GO", readme.upper())
        self.assertNotIn("](https://github.com/kmaksuut/upow-testnet/releases/latest", readme)


if __name__ == "__main__":
    unittest.main(verbosity=2)
