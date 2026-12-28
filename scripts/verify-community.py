#!/usr/bin/env python3
"""Verify community build artifacts and stage only the selected release assets."""

import argparse
import hashlib
import os
from pathlib import Path
import re
import shutil
import stat
import sys
import tempfile

from community_plan import ANDROID, TARGETS, selected


PACKAGES = {
    "web": {"kuku-remote-web.tar.gz"},
    "windows-x64": {
        "KuKu-Remote-windows-x64-setup.exe", "KuKu-Remote-windows-x64.msi",
        "kuku-remote-lite.exe", "kuku.exe",
    },
}
for arch in ("x64", "arm64"):
    for platform, suffix in (("linux", "deb"), ("macos", "app.tar.gz")):
        key = f"{platform}-{arch}"
        PACKAGES[key] = {f"KuKu-Remote-{key}.{suffix}", f"kuku-lite-cli-{key}.tar.gz"}
PACKAGES["ios-arm64"] = {"KuKu-Remote-ios-arm64-unsigned.ipa"}
SUMS = "SHA256SUMS"


def check_entry(path: Path, *, directory=False):
    info = path.lstat()
    if os.name == "nt" and info.st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT:
        raise ValueError(f"Unexpected reparse point: {path!r}")
    if directory:
        if not stat.S_ISDIR(info.st_mode):
            raise ValueError(f"Expected a directory: {path!r}")
    elif not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or not info.st_size:
        raise ValueError(f"Expected a non-empty regular file: {path!r}")


def manifest(folder: Path, expected: set[str]) -> dict[str, str]:
    path = folder / SUMS
    if path.stat().st_size > 4096:
        raise ValueError(f"Manifest too large: {path!r}")
    hashes = {}
    content = path.read_bytes().decode("ascii").replace("\r\n", "\n")
    for line in content.removesuffix("\n").split("\n"):
        match = re.fullmatch(r"([0-9a-fA-F]{64}) [ *]([A-Za-z0-9_.-]+)", line)
        if not match or match[2] not in expected or match[2] in hashes:
            raise ValueError(f"Malformed, unexpected or duplicate entry in {path!r}")
        hashes[match[2]] = match[1].lower()
    if hashes.keys() != expected:
        raise ValueError(f"Incomplete coverage in {path!r}")
    return hashes


def android_signer(certificate: Path, apk: str) -> str:
    # 签名作业已经使用 apksigner 验证 APK；这里只检查随包上传的验证记录及签名策略。
    if certificate.stat().st_size > 65536:
        raise ValueError(f"Certificate report too large for {apk}")
    lines = certificate.read_text(encoding="utf-8").splitlines()
    digests = [line for line in lines if re.match(r"Signer #\d+ certificate SHA-256 digest:", line)]
    if "Verifies" not in lines or len(digests) != 1:
        raise ValueError(f"Expected one verified signer for {apk}")
    match = re.fullmatch(r"Signer #1 certificate SHA-256 digest: ([0-9a-fA-F]{64})", digests[0])
    if not match:
        raise ValueError(f"Invalid certificate fingerprint for {apk}")
    fingerprint = match[1].lower()
    require = os.getenv("REQUIRE_ANDROID_SIGNING", "") or "false"
    pin = os.getenv("OSS_CERT_SHA256", "").lower()
    if require not in ("true", "false"):
        raise ValueError("Invalid REQUIRE_ANDROID_SIGNING")
    if pin and not re.fullmatch(r"[0-9a-f]{64}|[0-9a-f]{2}(?::[0-9a-f]{2}){31}", pin):
        raise ValueError("Invalid OSS_CERT_SHA256")
    if apk.endswith("-test.apk"):
        if pin or require == "true":
            raise ValueError(f"Persistent signing required for {apk}")
        return "test"  # 临时密钥按构建目标单独生成，指纹可以不同。
    if pin and pin.replace(":", "") != fingerprint:
        raise ValueError(f"Unexpected certificate fingerprint for {apk}")
    return fingerprint


def stage(folder: Path, target: str, version: str, release: Path, hashes: dict[str, str]):
    files = {item.name for item in folder.iterdir()}
    for name in files:
        check_entry(folder / name)
    flavor = ANDROID.get(target)
    if flavor:
        prefix = f"kuku-remote-{flavor}-android-arm64-v{version}"
        choices = files & {f"{prefix}-community.apk", f"{prefix}-test.apk"}
        if len(choices) != 1:
            raise ValueError(f"Expected exactly one versioned APK for {target}")
        apk = choices.pop()
        expected = {apk, "certificate.txt"}
    else:
        expected = PACKAGES[target]
    if files != expected | {SUMS}:
        raise ValueError(f"Missing or unexpected files for {target}: {files ^ (expected | {SUMS})!r}")

    # 只从白名单构造路径。对复制后的发布文件计算摘要，避免校验与发布内容脱节。
    for name, digest in manifest(folder, expected).items():
        dest = f"android-{flavor}-certificate.txt" if name == "certificate.txt" else name
        if dest in hashes:
            raise ValueError(f"Duplicate release asset: {dest}")
        shutil.copyfile(folder / name, release / dest)
        with (release / dest).open("rb") as src:
            actual = hashlib.file_digest(src, "sha256").hexdigest()
        if actual != digest:
            raise ValueError(f"SHA-256 mismatch: {target}/{name}")
        hashes[dest] = digest
    if flavor:
        return android_signer(release / f"android-{flavor}-certificate.txt", apk)
    return None


def collect(version: str, target: str):
    if not re.fullmatch(r"[0-9]+(?:\.[0-9]+){3}", version):
        raise ValueError("Invalid version: expected four numeric components")
    root = Path("artifacts")
    check_entry(root, directory=True)
    allowed = {f"kuku-remote-{key}-v{version}": key for key in selected("all")}
    found = {}
    for folder in root.iterdir():
        if folder.name not in allowed:
            raise ValueError(f"Unexpected artifact or version: {folder!r}")
        check_entry(folder, directory=True)
        found[allowed[folder.name]] = folder

    targets = selected(target)
    missing = [key for key in targets if key not in found]
    if target != "all" and missing:
        raise ValueError(f"Missing required targets: {', '.join(missing)}")
    if target == "all" and ("web" in missing or len(found) < 2):
        raise ValueError("A community release requires web and at least one native target")
    if os.path.lexists("release") or os.path.lexists("missing.txt"):
        raise ValueError("Output release/ or missing.txt already exists")

    # 缺少整个目标可预发布；已上传但不完整的目标必须失败，且不留下部分发布目录。
    with tempfile.TemporaryDirectory(dir=".") as work:
        release = Path(work) / "release"
        release.mkdir()
        hashes = {}
        signers = set()
        for key in targets:
            if key in found:
                signer = stage(found[key], key, version, release, hashes)
                if signer:
                    signers.add(signer)
        if len(signers) > 1:
            raise ValueError("Android signing modes or community certificates do not match")
        with (release / SUMS).open("w", encoding="ascii", newline="\n") as output:
            for name, digest in sorted(hashes.items()):
                output.write(f"{digest}  {name}\n")
        with Path("missing.txt").open("x", encoding="ascii", newline="\n") as output:
            output.writelines(f"{key}\n" for key in missing)
        release.rename("release")
    print(f"Verified {len(targets) - len(missing)}/{len(targets)} targets, {len(hashes)} assets")
    if missing:
        print("Missing: " + ", ".join(missing))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--version", required=True)
    parser.add_argument("--target", default="all", choices=TARGETS)
    args = parser.parse_args()
    try:
        collect(args.version, args.target)
    except (ValueError, OSError) as error:
        sys.exit(f"Community verification failed: {error}")
