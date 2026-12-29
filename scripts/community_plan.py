"""由同一提交的 VERSION 决定全部平台版本；补跑只调度缺少产物的平台。"""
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
}
ANDROID = {f"android-arm64-{f}": f for f in ("controller", "full", "agent")}
APPLE = ["macos-x64", "macos-arm64", "ios-arm64"]
NATIVE = [*DESKTOP, *APPLE, *ANDROID]
TARGETS = ["all", "android-only", "apple-only", "web", *NATIVE]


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
    if target == "apple-only":
        return APPLE.copy()
    return list(ANDROID) if target == "android-only" else [target]


def plan(target, value, artifacts=None):
    retry = artifacts is not None
    selected_keys = selected(target)
    pending = [k for k in selected_keys if k in NATIVE and
               (not retry or f"kuku-remote-{k}-v{value}" not in artifacts)]
    desktop = [dict(platform=k, os=DESKTOP[k][0], bundles=DESKTOP[k][1])
               for k in pending if k in DESKTOP]
    return dict(desktop=desktop, android=[ANDROID[k] for k in pending if k in ANDROID],
                apple=[k for k in pending if k in APPLE])


def apple_runner(primary, attempt):
    # macos-latest 与 macos-26 可能使用相同的 ARM 池，不把这两个别名当作两次独立机会。
    labels = ["macos-26-intel", "macos-15-intel", "macos-26"]
    if primary not in (*labels, "macos-latest"):
        raise ValueError("Invalid COMMUNITY_APPLE_RUNNER")
    if attempt not in (1, 2, 3, 4):
        raise ValueError("Invalid Apple attempt")
    if primary == "macos-latest":
        labels[-1] = primary
    labels.remove(primary)
    return [primary, *labels, primary][attempt - 1]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--artifacts", type=Path)
    parser.add_argument("--apple-attempt", type=int, choices=(2, 3, 4))
    args = parser.parse_args()
    if args.apple_attempt and not args.artifacts:
        parser.error("Apple retry requires an artifact inventory")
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
    if args.apple_attempt:
        matrix = dict(apple=matrix["apple"], desktop=[], android=[])
    print(f"version={value}")
    print(f"target={target}")
    print("native=" + str(bool(matrix["desktop"] or matrix["android"])).lower())
    print("apple=" + str(bool(matrix["apple"])).lower())
    if matrix["apple"]:
        primary = os.environ.get("COMMUNITY_APPLE_RUNNER") or "macos-26-intel"
        print("apple_runner=" + apple_runner(primary, args.apple_attempt or (2 if artifacts is not None else 1)))
    print("matrix=" + json.dumps(matrix, separators=(",", ":")))
    print("web=" + str("web" in selected(target)).lower())


if __name__ == "__main__":
    main()
