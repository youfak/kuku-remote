"""只合并同仓库、同主分支提交、同工作流的全量构建；指定目标不能回退用旧包。"""
import json
import os
from pathlib import Path
import shutil
import sys
from community_plan import selected


def validate(run, env):
    repo = env["GITHUB_REPOSITORY"]
    if not (
        str(run["id"]) == env["BASE_RUN"] != env["GITHUB_RUN_ID"]
        and run["repository"]["full_name"] == run["head_repository"]["full_name"] == repo
        and run["head_sha"] == env["GITHUB_SHA"]
        and run["head_branch"] == "main"
        and run["status"] == "completed"
        and run["event"] in ("push", "workflow_dispatch")
        and run["path"] == ".github/workflows/community-build.yml"
        and run["display_title"] == f"Community · all · {env['GITHUB_SHA']}"
    ):
        raise ValueError("base_run must be a completed full build of the same main SHA")


def combine(target, version, current=Path("artifacts"), old=Path("previous")):
    required = selected(target)
    for platform in selected("all"):
        name = f"kuku-remote-{platform}-v{version}"
        dest = current / name
        src = old / name
        if platform in required:
            if not dest.is_dir():
                raise ValueError(f"Missing newly requested target: {platform}")
        elif src.is_dir() and not src.is_symlink():
            shutil.copytree(src, dest, symlinks=True)


if __name__ == "__main__":
    validate(json.loads(Path(sys.argv[1]).read_text(encoding="utf-8")), os.environ)
    if sys.argv[2:] != ["--check"]:
        combine(os.environ["TARGET"], os.environ["VERSION"])
