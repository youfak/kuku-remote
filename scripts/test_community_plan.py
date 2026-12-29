import tempfile
import os
import subprocess
import sys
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
        self.assertEqual(len(matrix["desktop"]), 3)
        self.assertEqual(matrix["apple"], ["macos-x64", "macos-arm64", "ios-arm64"])
        self.assertEqual(plans.plan("ios-arm64", VER)["apple"], ["ios-arm64"])
        self.assertFalse(plans.plan("linux-x64", VER)["apple"])
        self.assertEqual(len(matrix["android"]), 3)
        self.assertEqual(len(plans.selected("android-only")), 3)
        self.assertEqual(plans.plan("apple-only", VER), dict(desktop=[], android=[], apple=plans.APPLE))
        self.assertFalse(any(plans.plan("web", VER).values()))
        self.assertEqual(plans.plan("android-arm64-agent", VER)["android"], ["agent"])
        with self.assertRaises(ValueError):
            plans.plan("shell", VER)

    def test_retry(self):
        present = {f"kuku-remote-{p}-v{VER}" for p in plans.NATIVE}
        self.assertFalse(any(plans.plan("all", VER, present).values()))
        for missing in plans.APPLE:
            remaining = present - {f"kuku-remote-{missing}-v{VER}"}
            remaining.add(f"kuku-remote-{missing}-v0.1.9.034")
            retry = plans.plan("all", VER, remaining)
            self.assertEqual(retry["apple"], [missing])
            self.assertFalse(retry["desktop"] or retry["android"])

    def test_apple_runner(self):
        for primary in ("macos-15-intel", "macos-26-intel", "macos-26", "macos-latest"):
            labels = [plans.apple_runner(primary, i) for i in range(1, 5)]
            self.assertEqual(labels[0], primary)
            self.assertEqual(labels[-1], primary)
            self.assertEqual({s.replace("macos-latest", "macos-26") for s in labels[:3]},
                             {"macos-26-intel", "macos-15-intel", "macos-26"})
        with self.assertRaises(ValueError):
            plans.apple_runner("self-hosted", 1)
        for i in (0, 5):
            with self.assertRaises(ValueError):
                plans.apple_runner("macos-26-intel", i)

    def test_independent_recovery(self):
        present = {f"kuku-remote-{p}-v{VER}" for p in ("macos-x64", "android-arm64-full")}
        retry = plans.plan("all", VER, present)
        self.assertEqual(retry["apple"], ["macos-arm64", "ios-arm64"])
        self.assertEqual(retry["android"], ["controller", "agent"])
        self.assertFalse(plans.plan("macos-x64", VER, present)["apple"])
        self.assertFalse(plans.plan("android-only", VER, set())["apple"])

    def test_independent_job_outputs(self):
        script = Path(plans.__file__).resolve()
        with tempfile.TemporaryDirectory() as work:
            names = Path(work) / "first-round"
            def run(target, present=None):
                cmd = [sys.executable, "-B", script]
                if present is not None:
                    names.write_text("".join(f"kuku-remote-{p}-v{plans.version(script.parent.parent)}\n" for p in present))
                    cmd.extend(["--artifacts", str(names)])
                output = subprocess.check_output(
                    cmd, cwd=script.parent.parent, text=True, timeout=5,
                    env={**os.environ, "TARGET":target, "ANDROID_ONLY":"false",
                         "COMMUNITY_APPLE_RUNNER":"", "BASE_RUN":""})
                return dict(line.split("=", 1) for line in output.splitlines())

            primary = run("apple-only")
            self.assertEqual(primary["native"], "false")
            self.assertEqual(primary["apple_runner"], "macos-26-intel")
            remaining = run("all", ["macos-x64", *plans.DESKTOP, *plans.ANDROID])
            self.assertEqual(remaining["native"], "false")
            self.assertEqual(remaining["apple_runner"], "macos-15-intel")
            self.assertEqual(json.loads(remaining["matrix"])["apple"], ["macos-arm64", "ios-arm64"])
            other = run("all", plans.APPLE)
            self.assertEqual(other["apple"], "false")
            self.assertNotIn("apple_runner", other)
            self.assertEqual(other["native"], "true")
            self.assertEqual(run("web")["apple"], "false")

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
