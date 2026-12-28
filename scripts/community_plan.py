"""由同一提交的 VERSION 决定全部平台版本；第二轮只调度缺产物的平台。"""
import argparse
import json
import os
from pathlib import Path
import re
import tomllib

DESKTOP = {
    "windows-x64": ("windows-latest", "nsis,msi"),
    "linux-x64": ("ubuntu-24.04", "deb"),
    "linux-arm64": ("ubuntu-24.04-arm", "deb"),
    "macos-arm64": ("macos-latest", "app"),
    "macos-x64": ("macos-15-intel", "app"),
}
ANDROID = {f"android-arm64-{f}": f for f in ("controller", "full", "agent")}
NATIVE = [*DESKTOP, "ios-arm64", *ANDROID]
TARGETS = ["all", "android-only", "web", *NATIVE]


def version(root=Path(".")):
    value = (root / "VERSION").read_text(encoding="utf-8").strip()
    if not re.fullmatch(r"[0-9]+(?:\.[0-9]+){2}\.[0-9]{3,4}", value):
        raise ValueError("expected VERSION X.Y.Z.BBB(B)")
    semver = value.rsplit(".", 1)[0]
    for name in ("package.json", "src-tauri/tauri.conf.json"):
        if json.loads((root / name).read_text(encoding="utf-8"))["version"] != semver:
            raise ValueError(f"{name} version differs from {semver}")
    workspace = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]
    if workspace["package"]["version"] != semver:
        raise ValueError(f"Cargo.toml version differs from {semver}")
    return value


def selected(target):
    if target not in TARGETS:
        raise ValueError("unknown target")
    if target == "all":
        return ["web", *NATIVE]
    return list(ANDROID) if target == "android-only" else [target]


def plan(target, value, artifacts=None):
    retry = artifacts is not None
    selected_keys = selected(target)
    pending = [k for k in selected_keys if k in NATIVE and
               (not retry or f"kuku-remote-{k}-v{value}" not in artifacts)]
    desktop = []
    for k in pending:
        if k in DESKTOP:
            os_name, bundles = DESKTOP[k]
            if retry and k.startswith("macos-"):
                os_name = "macos-15-intel" if k == "macos-arm64" else "macos-latest"
            desktop.append(dict(platform=k, os=os_name, bundles=bundles))
    ios = ("macos-15-intel" if retry else "macos-latest") if "ios-arm64" in pending else ""
    return dict(desktop=desktop, android=[ANDROID[k] for k in pending if k in ANDROID], ios=ios)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--artifacts", type=Path)
    args = parser.parse_args()
    value = version()
    target = os.environ.get("TARGET") or "all"
    if os.environ.get("ANDROID_ONLY") == "true":
        if target not in ("all", "android-only"):
            parser.error("select either android_only or a single platform")
        target = "android-only"
    base = os.environ.get("BASE_RUN", "")
    if base and (not re.fullmatch("[1-9][0-9]{0,19}", base) or target == "all"):
        parser.error("base_run requires a numeric run ID and a specific target")
    artifacts = None
    if args.artifacts:
        artifacts = set(args.artifacts.read_text(encoding="utf-8").splitlines())
    matrix = plan(target, value, artifacts)
    print(f"version={value}")
    print(f"target={target}")
    print("native=" + str(any(matrix.values())).lower())
    print("matrix=" + json.dumps(matrix, separators=(",", ":")))
    print("web=" + str("web" in selected(target)).lower())


if __name__ == "__main__":
    main()
