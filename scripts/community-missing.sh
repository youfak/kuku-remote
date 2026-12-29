#!/usr/bin/env bash
set -euo pipefail
# 只在同一次运行内补包；API 失败绝不当作空清单。
query() {
  local i
  for i in 1 2 3; do
    if gh api "$@" > "$RUNNER_TEMP/response"; then return 0; fi
    if (( i < 3 )); then sleep "$((i * 5))"; fi
  done
  echo "::error::Cannot query build state after three attempts" >&2
  return 1
}

inventory() {
  query --paginate "repos/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID/artifacts?per_page=100" \
    --jq '.artifacts[] | select(.expired == false) | .name'
  python3 scripts/community_plan.py --artifacts "$RUNNER_TEMP/response" "$@" > "$RUNNER_TEMP/plan"
}

if [[ -z "${APPLE_ATTEMPT:-}" ]]; then
  inventory
else
  [[ "$APPLE_ATTEMPT" =~ ^[234]$ ]] || exit 2
  # 避免为过期提交分配 Mac；最后一轮在 Linux 等待，不占用 macOS。
  waited=no
  while true; do
    query "repos/$GITHUB_REPOSITORY/commits/main" --jq .sha
    head_sha=$(cat "$RUNNER_TEMP/response")
    [[ "$head_sha" =~ ^[0-9a-f]{40}$ ]] || { echo "::error::Invalid main SHA"; exit 1; }
    if [[ "$head_sha" != "$GITHUB_SHA" ]]; then
      echo "apple=false" >> "$GITHUB_OUTPUT"
      echo "Newer main detected. Skipping Apple recovery." >> "$GITHUB_STEP_SUMMARY"
      exit 0
    fi
    inventory --apple-attempt "$APPLE_ATTEMPT"
    if ! grep -qx 'apple=true' "$RUNNER_TEMP/plan"; then break; fi
    if [[ "$APPLE_ATTEMPT" != 4 || "$waited" == yes ]]; then break; fi
    minutes="${APPLE_RETRY_MINUTES:-10}"
    [[ "$minutes" =~ ^([1-9]|[12][0-9]|30)$ ]] || { echo "::error::Expected retry delay 1..30"; exit 2; }
    echo "Apple packages still missing. Rechecking in $minutes min." >> "$GITHUB_STEP_SUMMARY"
    sleep "$((minutes * 60))"
    waited=yes
  done
  echo "Apple attempt $APPLE_ATTEMPT: $(grep ^matrix= "$RUNNER_TEMP/plan")" >> "$GITHUB_STEP_SUMMARY"
fi
tee -a "$GITHUB_OUTPUT" < "$RUNNER_TEMP/plan"
