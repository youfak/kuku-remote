#!/usr/bin/env bash
# 已校验的完整包才允许晋升为 latest。独立补包与缺包不覆盖已有版本。
set -euo pipefail
[[ "$GITHUB_REPOSITORY" == youfak/kuku-remote && "$GITHUB_REF" == refs/heads/main ]]
[[ "$VERSION" == "$(tr -d '\r' < VERSION)" && -s release/SHA256SUMS && -f missing.txt ]]
tag="community-v$VERSION-r$GITHUB_RUN_NUMBER-a$GITHUB_RUN_ATTEMPT"
title="KuKu Remote $VERSION · Community $GITHUB_RUN_NUMBER.$GITHUB_RUN_ATTEMPT"
flags=(--latest)
{
  echo "KuKu Remote 社区构建 · $VERSION · $GITHUB_SHA"
  if [[ "$TARGET" != all && -z "$BASE_RUN" ]]; then
    flags=(--prerelease --latest=false)
    title="$title · $TARGET"
    echo "独立补包：$TARGET，不覆盖完整版本。"
  fi
  if [[ -n "$BASE_RUN" ]]; then
    echo "本次补包：$TARGET，复用同一提交的 [全量构建]($GITHUB_SERVER_URL/$GITHUB_REPOSITORY/actions/runs/$BASE_RUN)。"
  fi
  if [[ -s missing.txt ]]; then
    flags=(--prerelease --latest=false)
    echo "预发布，缺少平台：$(paste -sd, missing.txt)。"
  fi
  if compgen -G 'release/*-test.apk' >/dev/null; then
    echo "Android 使用临时测试签名，不能跨构建覆盖升级。"
  fi
  echo "iOS/iPadOS IPA 需自行签名，macOS 应用未公证。请用 SHA256SUMS 核对附件。"
  echo "[构建记录]($GITHUB_SERVER_URL/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID)"
} > notes.md
cat notes.md >> "$GITHUB_STEP_SUMMARY"
head_sha=$(gh api "repos/$GITHUB_REPOSITORY/commits/main" --jq .sha)
[[ -n "$head_sha" ]] || { echo "::error::Cannot determine main SHA"; exit 1; }
if [[ "$head_sha" != "$GITHUB_SHA" ]]; then
  echo "Newer main detected; skipping obsolete release." >> "$GITHUB_STEP_SUMMARY"
  exit 0
fi
gh release create "$tag" --repo "$GITHUB_REPOSITORY" --target "$GITHUB_SHA" \
  --title "$title" "${flags[@]}" --notes-file notes.md release/* >> "$GITHUB_STEP_SUMMARY"
