#!/usr/bin/env bash
set -euo pipefail
# 只有拿到完整清单后才调度补包。网络错误不能被当作“全部缺失”。
available="$RUNNER_TEMP/available"
for attempt in 1 2 3; do
  if gh api --paginate "repos/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID/artifacts?per_page=100" \
      --jq '.artifacts[] | select(.expired == false) | .name' > "$available"; then
    python3 scripts/community_plan.py --artifacts "$available" | tee -a "$GITHUB_OUTPUT"
    exit 0
  fi
  if (( attempt < 3 )); then sleep "$((attempt * 5))"; fi
done
echo "::error::Could not read the artifact list after 3 attempts" >&2
exit 1
