import tempfile
import json
import unittest
from pathlib import Path

import community_plan as plans
import community_base as base

VER = "0.1.9.050"


class PlanTests(unittest.TestCase):
    def test_version(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            (root / "src-tauri").mkdir()
            for f in ("src-tauri/tauri.conf.json", "package.json"):
                (root / f).write_text(json.dumps({"version": "0.1.9"}))
            (root / "Cargo.toml").write_text('[workspace.package]\nversion="0.1.9"\n')
            (root / "VERSION").write_text(VER)
            self.assertEqual(plans.version(root), VER)
            for bad in ("0.1.9", "0.1.10.001", "bad\nvalue"):
                (root / "VERSION").write_text(bad)
                with self.assertRaises(ValueError):
                    plans.version(root)

    def test_matrix(self):
        all_keys = plans.selected("all")
        self.assertEqual(len(set(all_keys)), 10)
        matrix = plans.plan("all", VER)
        self.assertEqual(len(matrix["desktop"]), 5)
        self.assertEqual(len(matrix["android"]), 3)
        self.assertEqual(len(plans.selected("android-only")), 3)
        self.assertFalse(any(plans.plan("web", VER).values()))
        self.assertEqual(plans.plan("android-arm64-agent", VER)["android"], ["agent"])
        with self.assertRaises(ValueError):
            plans.plan("shell", VER)

    def test_retry(self):
        present = {f"kuku-remote-{p}-v{VER}" for p in plans.NATIVE}
        self.assertFalse(any(plans.plan("all", VER, present).values()))
        for missing, backup in (("macos-x64", "macos-latest"), ("macos-arm64", "macos-15-intel")):
            remaining = present - {f"kuku-remote-{missing}-v{VER}"}
            remaining.add(f"kuku-remote-{missing}-v0.1.9.034")
            retry = plans.plan("all", VER, remaining)
            self.assertEqual(retry["desktop"], [dict(platform=missing, os=backup, bundles="app")])
            self.assertFalse(retry["ios"] or retry["android"])
        self.assertEqual(plans.plan("ios-arm64", VER, set())["ios"], "macos-15-intel")

    def test_provenance(self):
        env = dict(GITHUB_REPOSITORY="fork/repo", GITHUB_SHA="abc", GITHUB_RUN_ID="43", BASE_RUN="42")
        run = dict(id=42, head_sha="abc", head_branch="main", status="completed",
                   repository={"full_name":"fork/repo"}, head_repository={"full_name":"fork/repo"},
                   path=".github/workflows/community-build.yml", display_title="Community · all · abc",
                   event="push")
        base.validate(run, env)
        for key in run:
            with self.assertRaises((ValueError, KeyError, TypeError)):
                base.validate({**run, key:"bad"}, env)

    def test_new_target_mandatory(self):
        with tempfile.TemporaryDirectory() as work:
            here=Path(work)/"now"
            old=Path(work)/"old"
            here.mkdir()
            web=f"kuku-remote-web-v{VER}"
            (old/web).mkdir(parents=True)
            with self.assertRaises(ValueError):
                base.combine("web", VER, here, old)
            (here/f"kuku-remote-macos-arm64-v{VER}").mkdir()
            base.combine("macos-arm64", VER, here, old)
            self.assertTrue((here/web).is_dir())


if __name__ == "__main__":
    unittest.main()
