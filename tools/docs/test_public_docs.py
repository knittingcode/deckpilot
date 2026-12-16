#!/usr/bin/env python3
"""Each check of tools/docs/public_docs.py fails on the drift it is for, on a
copy of the repository's public documents (CI job "Public docs in sync").

    python3 -I tools/docs/test_public_docs.py
"""

import json
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
import unittest

REPO = pathlib.Path(__file__).resolve().parents[2]
SCRIPT = REPO / "tools/docs/public_docs.py"


class PublicDocs(unittest.TestCase):
    """One copy of the repository's files (tracked and new, not ignored);
    each test edits it and the edits are undone afterwards."""

    @classmethod
    def setUpClass(cls):
        cls.root = pathlib.Path(tempfile.mkdtemp(prefix="public-docs-"))
        listed = subprocess.run(
            ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"],
            cwd=REPO,
            capture_output=True,
            check=True,
        ).stdout.decode()
        for path in filter(None, listed.split("\0")):
            source = REPO / path
            if source.is_file():
                target = cls.root / path
                target.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(source, target)

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.root)

    def setUp(self):
        self.originals = {}

    def tearDown(self):
        for path, text in self.originals.items():
            (self.root / path).write_text(text, encoding="utf-8")

    def keep(self, path):
        if path not in self.originals:
            self.originals[path] = (self.root / path).read_text(encoding="utf-8")

    def check(self, only):
        result = subprocess.run(
            [sys.executable, "-I", str(SCRIPT), "check", "--only", only],
            env={**os.environ, "PUBLIC_DOCS_ROOT": str(self.root)},
            capture_output=True,
            text=True,
        )
        return result.returncode, result.stdout + result.stderr

    def edit(self, path, old, new):
        self.keep(path)
        file = self.root / path
        text = file.read_text(encoding="utf-8")
        self.assertIn(old, text)
        file.write_text(text.replace(old, new, 1), encoding="utf-8")

    def append(self, path, text):
        self.keep(path)
        with open(self.root / path, "a", encoding="utf-8") as handle:
            handle.write(text)

    def test_the_copy_passes(self):
        code, output = self.check("blocks,versions,links,website")
        self.assertEqual(code, 0, output)

    def test_a_stale_latest_version_fails(self):
        self.append("README.md", "\nThe latest release is v0.15.0.\n")
        code, output = self.check("versions")
        self.assertEqual(code, 1)
        self.assertIn("names 0.15.0 as the latest or current version", output)

    def test_an_unlisted_version_literal_fails(self):
        self.append("SECURITY.md", "\nFixed in 0.21.0.\n")
        code, output = self.check("versions")
        self.assertEqual(code, 1)
        self.assertIn("SECURITY.md", output)
        self.assertIn("version literal 0.21.0", output)

    def test_other_products_versions_are_not_deckpilot_versions(self):
        self.append(
            "docs/security.md",
            "\nBuilt with Node 20.11.1 and version 1.2.3 of the foo library; serde 1.0.230,"
            " wasmtime 50.0.1, rusqlite 0.32.1, Node v20.11.1, the docker plugin 0.1.1 and 0.3.1.\n",
        )
        code, output = self.check("versions")
        self.assertEqual(code, 0, output)

    def test_deckpilot_versions_are_recognised_in_every_form(self):
        self.append(
            "docs/security.md",
            "\nDeckPilot 0.4.0 and the tag v0.9.0, the release 0.19.1, and the next one, 0.23.0.\n",
        )
        code, output = self.check("versions")
        self.assertEqual(code, 1)
        for literal in ["0.4.0", "v0.9.0", "0.19.1", "0.23.0"]:
            self.assertIn(f"version literal {literal};", output)

    def test_a_version_in_the_website_fails(self):
        self.edit("website/src/i18n/en.ts", "'Desktop notifications'", "'Desktop notifications (new in 0.22.1)'")
        code, output = self.check("versions")
        self.assertEqual(code, 1)
        self.assertIn("website/src/i18n/en.ts", output)

    def test_a_claim_from_before_the_first_release_fails(self):
        self.append("docs/updates.md", "\nNo release has been published yet.\n")
        code, output = self.check("versions")
        self.assertEqual(code, 1)
        self.assertIn("only before the first release", output)

    def test_a_listed_literal_that_is_gone_fails(self):
        self.edit("README.md", "With 0.15.0 and earlier", "With old packages")
        code, output = self.check("versions")
        self.assertEqual(code, 1)
        self.assertIn("no longer names 0.15.0", output)

    def test_a_broken_link_and_anchor_fail(self):
        self.append("docs/README.md", "\n[gone](no-such-page.md) [heading](devices.md#no-such-heading)\n")
        code, output = self.check("links")
        self.assertEqual(code, 1)
        self.assertIn("no-such-page.md does not exist", output)
        self.assertIn("has no heading #no-such-heading", output)

    def test_a_renamed_heading_breaks_its_links(self):
        self.edit("docs/devices.md", "## Verification levels", "## Levels of verification")
        code, output = self.check("links")
        self.assertEqual(code, 1)
        self.assertIn("#verification-levels", output)

    def test_bare_repository_urls_are_checked(self):
        self.append("docs/README.md", "\nSee https://github.com/knittingcode/deckpilot/blob/main/docs/no-such-page.md\n")
        self.append(
            "website/src/content/docs/en/plugins.md",
            "\n[x](https://github.com/knittingcode/deckpilot/blob/main/no-such-file.md)\n",
        )
        code, output = self.check("links")
        self.assertEqual(code, 1)
        self.assertIn("docs/README.md", output)
        self.assertIn("website/src/content/docs/en/plugins.md", output)

    def test_the_app_links_into_the_documents(self):
        self.edit("website/src/content/docs/en/installation.md", "### AppImage", "### The AppImage")
        code, output = self.check("links")
        self.assertEqual(code, 1)
        self.assertIn("apps/desktop/src/lib/device-access.ts", output)

    def test_a_hand_edited_generated_block_fails(self):
        self.edit("README.md", "| Terminal |", "| Terminal (all platforms) |")
        code, output = self.check("blocks")
        self.assertEqual(code, 1)
        self.assertIn("not current", output)

    def test_the_readme_shows_the_published_release_not_the_source_tree(self):
        self.keep("docs/generated/facts.json")
        facts_path = self.root / "docs/generated/facts.json"
        facts = json.loads(facts_path.read_text(encoding="utf-8"))
        facts["features"]["windowsTerminalSessions"] = True
        facts["bundledPlugins"].append(dict(facts["bundledPlugins"][0], id="deckpilot.calls"))
        facts_path.write_text(json.dumps(facts), encoding="utf-8")
        self.keep("website/src/i18n/en.ts")
        self.keep("website/src/i18n/pl.ts")
        for lang in ["en", "pl"]:
            self.edit(f"website/src/i18n/{lang}.ts", "pluginTexts: {", "pluginTexts: {\n    'deckpilot.calls': 'x',")
        # Unreleased changes do not touch the generated blocks.
        code, output = self.check("blocks,website")
        self.assertEqual(code, 0, output)

    def test_a_published_release_needs_its_facts_with_the_baseline(self):
        self.keep("tools/release-pipeline/compat-baseline")
        (self.root / "tools/release-pipeline/compat-baseline").write_text("v0.99.0\n", encoding="utf-8")
        code, output = self.check("website")
        self.assertEqual(code, 1)
        self.assertIn("compat-baseline is v0.99.0, but the newest release facts are those of", output)

    def test_new_facts_need_text_in_both_languages(self):
        self.keep("docs/generated/facts.json")
        facts_path = self.root / "docs/generated/facts.json"
        facts = json.loads(facts_path.read_text(encoding="utf-8"))
        facts["modules"].append(dict(facts["modules"][0], id="calls", name="Calls"))
        facts_path.write_text(json.dumps(facts), encoding="utf-8")
        code, output = self.check("website")
        self.assertEqual(code, 1)
        self.assertIn("website/src/i18n/en.ts: moduleTexts has no text for calls", output)
        self.assertIn("website/src/i18n/pl.ts: moduleTexts has no text for calls", output)

    def test_a_snapshot_must_match_the_published_pins(self):
        snapshots = sorted((self.root / "website/src/data/release-facts").glob("*.json"))
        self.assertTrue(snapshots)
        self.keep(snapshots[0].relative_to(self.root).as_posix())
        facts = json.loads(snapshots[0].read_text(encoding="utf-8"))
        facts["bundledPlugins"][0]["version"] = "9.9.9"
        snapshots[0].write_text(json.dumps(facts), encoding="utf-8")
        code, output = self.check("website")
        self.assertEqual(code, 1)
        self.assertIn("differ from the published pins", output)


if __name__ == "__main__":
    unittest.main(verbosity=2)
