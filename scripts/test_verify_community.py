"""Run with python3 scripts/test_verify_community.py; no signing keys or SDK needed."""

import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).with_name("verify-community.py").resolve()
VERSION = "0.1.9.050"
WEB = "kuku-remote-web.tar.gz"
IPA = "KuKu-Remote-ios-arm64-unsigned.ipa"


class CommunityVerification(unittest.TestCase):
    def setUp(self):
        workspace = tempfile.TemporaryDirectory()
        self.addCleanup(workspace.cleanup)
        self.root = Path(workspace.name)
        self.release = self.root / "release"
        self.missing = self.root / "missing.txt"

    def artifact(self, target, files):
        folder = self.root / "artifacts" / f"kuku-remote-{target}-v{VERSION}"
        folder.mkdir(parents=True)
        manifest = []
        for name, data in files.items():
            (folder / name).write_bytes(data)
            manifest.append(f"{hashlib.sha256(data).hexdigest()}  {name}\n")
        (folder / "SHA256SUMS").write_text("".join(manifest), encoding="ascii")
        return folder

    def verify(self, *args, success=True, **env):
        result = subprocess.run(
            [sys.executable, "-B", SCRIPT, "--version", VERSION, *args],
            cwd=self.root, capture_output=True, text=True, timeout=5,
            env={**os.environ, "REQUIRE_ANDROID_SIGNING": "", "OSS_CERT_SHA256": "", **env},
        )
        if success:
            self.assertEqual(result.returncode, 0, result.stderr)
        else:
            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertNotIn("Traceback", result.stderr)
            self.assertFalse(self.release.exists())
            self.assertFalse(self.missing.exists())

    def android(self, flavor="full", key="ab" * 32, signing="community", version=VERSION):
        filename = f"kuku-remote-{flavor}-android-arm64-v{version}-{signing}.apk"
        certificate = f"Verifies\nSigner #1 certificate SHA-256 digest: {key}\n"
        return self.artifact(f"android-arm64-{flavor}", {
            filename: b"apk", "certificate.txt": certificate.encode(),
        })

    def test_apple_only_isolated_supplement(self):
        self.artifact("ios-arm64", {IPA: b"ios"})
        for arch in ("x64", "arm64"):
            self.artifact(f"macos-{arch}", {
                f"KuKu-Remote-macos-{arch}.app.tar.gz": b"desktop",
                f"kuku-lite-cli-macos-{arch}.tar.gz": b"tools",
            })
        self.verify("--target", "apple-only")
        self.assertEqual(self.missing.read_bytes(), b"")
        self.assertEqual(len((self.release / "SHA256SUMS").read_text().splitlines()), 5)

    def test_apple_only_requires_all_three(self):
        self.artifact("ios-arm64", {IPA: b"ios"})
        self.verify("--target", "apple-only", success=False)

    def test_android_only_with_test_keys(self):
        for n, flavor in enumerate(("full", "controller", "agent")):
            self.android(flavor, str(n) * 64, "test")
        self.verify("--target", "android-only")
        self.assertEqual(self.missing.read_bytes(), b"")
        self.assertEqual(len(list(self.release.iterdir())), 7)

    def test_android_only_requires_all_three(self):
        self.android()
        self.verify("--target", "android-only", success=False)

    def test_rejects_mixed_keys(self):
        self.android()
        self.android("controller")
        self.android("agent", "ff" * 32)
        self.verify("--target", "android-only", success=False)

    def test_rejects_mixed_signing_modes(self):
        self.android()
        self.android("controller")
        self.android("agent", signing="test")
        self.verify("--target", "android-only", success=False)

    def test_rejects_multiple_signers(self):
        self.android(key="ab" * 32 + "\nSigner #2 certificate SHA-256 digest: " + "cd" * 32)
        self.verify("--target", "android-arm64-full", success=False)

    def test_rejects_truncated_certificate(self):
        self.android(key="cd")
        self.verify("--target", "android-arm64-full", success=False)

    def test_rejects_untrusted_fingerprint(self):
        self.android()
        self.verify("--target", "android-arm64-full", OSS_CERT_SHA256="cd" * 32, success=False)

    def test_enforces_persistent_signing(self):
        self.android(signing="test")
        self.verify("--target", "android-arm64-full", REQUIRE_ANDROID_SIGNING="true", success=False)
        self.verify("--target", "android-arm64-full", OSS_CERT_SHA256="ab" * 32, success=False)

    def test_single_android(self):
        source = self.android()
        self.verify("--target", "android-arm64-full", OSS_CERT_SHA256=":".join(["AB"] * 32))
        self.assertEqual(
            (self.release / "android-full-certificate.txt").read_bytes(),
            (source / "certificate.txt").read_bytes(),
        )
        self.assertEqual(self.missing.read_bytes(), b"")

    def test_all_ten_targets(self):
        self.artifact("web", {WEB: b"web"})
        self.artifact("ios-arm64", {IPA: b"ios"})
        self.artifact("windows-x64", {
            "KuKu-Remote-windows-x64-setup.exe": b"setup",
            "KuKu-Remote-windows-x64.msi": b"msi",
            "kuku-remote-lite.exe": b"lite", "kuku.exe": b"cli",
        })
        for arch in ("x64", "arm64"):
            self.artifact(f"linux-{arch}", {
                f"KuKu-Remote-linux-{arch}.deb": b"deb",
                f"kuku-lite-cli-linux-{arch}.tar.gz": b"linux",
            })
            self.artifact(f"macos-{arch}", {
                f"KuKu-Remote-macos-{arch}.app.tar.gz": b"app",
                f"kuku-lite-cli-macos-{arch}.tar.gz": b"mac",
            })
        for flavor in ("full", "controller", "agent"):
            self.android(flavor)
        self.verify(REQUIRE_ANDROID_SIGNING="true")
        self.assertEqual(self.missing.read_bytes(), b"")
        assets = sorted(self.release.iterdir(), key=lambda path: path.name)
        self.assertEqual(len(assets), 21)
        lines = (self.release / "SHA256SUMS").read_text().splitlines()
        self.assertEqual(lines, [
            f"{hashlib.sha256(path.read_bytes()).hexdigest()}  {path.name}"
            for path in assets if path.name != "SHA256SUMS"
        ])

    def test_rejects_incomplete_or_invalid_manifest(self):
        folder = self.android()
        path = folder / "SHA256SUMS"
        apk, cert = path.read_text().splitlines()
        for invalid in (
            apk, cert, f"{apk}\n{apk}\n{cert}", f"{apk}\n{cert}\n",
            f"{apk}\n{cert.replace('certificate.txt', '../certificate.txt')}",
            f"{apk}\n{cert.replace('certificate.txt', '/etc/passwd')}",
            f"{apk}\n{cert}\n{cert.replace('certificate.txt', 'other')}",
            f"{apk}\v{cert}", f"{apk}\n{cert[1:]}",
        ):
            with self.subTest(invalid=invalid):
                path.write_text(invalid + "\n", encoding="ascii")
                self.verify("--target", "android-arm64-full", success=False)

    def test_damaged_present_target_blocks_partial_release(self):
        self.artifact("web", {WEB: b"web"})
        self.artifact("ios-arm64", {IPA: b"ios"})
        folder = self.android()
        (folder / "certificate.txt").write_bytes(
            b"Verifies\nSigner #1 certificate SHA-256 digest: " + b"cd" * 32 + b"\n"
        )
        self.verify(success=False)

    def test_rejects_wrong_apk_version(self):
        self.android(version="1.2.3.456")
        self.verify("--target", "android-arm64-full", success=False)

    def test_rejects_unknown_artifact(self):
        self.artifact("web", {WEB: b"web"})
        self.artifact("ios-arm64", {IPA: b"ios"})
        self.artifact("linux-unknown", {"arbitrary": b"x"})
        self.verify(success=False)

    def test_rejects_empty_or_extra_file(self):
        folder = self.artifact("web", {WEB: b""})
        self.verify("--target", "web", success=False)
        (folder / WEB).write_bytes(b"web")
        (folder / "SHA256SUMS").write_text(f"{hashlib.sha256(b'web').hexdigest()}  {WEB}\n")
        (folder / ".hidden").write_bytes(b"unexpected")
        self.verify("--target", "web", success=False)

    def test_rejects_link(self):
        folder = self.artifact("web", {WEB: b"web"})
        os.link(folder / WEB, self.root / "outside")
        self.verify("--target", "web", success=False)

    def test_requires_web_and_at_least_one_native(self):
        self.artifact("web", {WEB: b"web"})
        self.verify(success=False)
        self.verify("--target", "ios-arm64", success=False)
        self.verify("--target", "web")
        self.assertEqual(self.missing.read_bytes(), b"")

    def test_rejects_native_only(self):
        self.artifact("ios-arm64", {IPA: b"ios"})
        self.android()
        self.verify(success=False)

    def test_root_version_must_match(self):
        self.artifact("web", {WEB: b"web"})
        self.verify("--target", "web", "--version", "1.2.3.456", success=False)

    def test_partial_release(self):
        self.artifact("web", {WEB: b"web"})
        self.artifact("ios-arm64", {IPA: b"ios"})
        self.verify()
        self.assertEqual(set(self.missing.read_text().splitlines()), {
            "windows-x64", "linux-x64", "linux-arm64", "macos-x64", "macos-arm64",
            "android-arm64-full", "android-arm64-controller", "android-arm64-agent",
        })
        self.assertEqual((self.release / IPA).read_bytes(), b"ios")
        self.assertEqual((self.release / "SHA256SUMS").read_text(), (
            f"{hashlib.sha256(b'ios').hexdigest()}  {IPA}\n"
            f"{hashlib.sha256(b'web').hexdigest()}  {WEB}\n"
        ))


if __name__ == "__main__":
    unittest.main()
