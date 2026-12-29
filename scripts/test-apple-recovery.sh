#!/usr/bin/env bash
# 仅模拟 GitHub 清单、分支和等待，不联网、不申请 Runner。
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
export RUNNER_TEMP="$tmp" GITHUB_OUTPUT="$tmp/output" GITHUB_STEP_SUMMARY="$tmp/summary"
export GITHUB_RUN_ID=42 GITHUB_REPOSITORY=fixture/remote GITHUB_SHA
GITHUB_SHA=$(printf 'a%.0s' {1..40})
export TARGET=all ANDROID_ONLY=false BASE_RUN="" COMMUNITY_APPLE_RUNNER=macos-26-intel
export APPLE_RETRY_MINUTES=10 SCENARIO=missing VERSION
VERSION=$(tr -d '\r' < VERSION)

sleep() { echo "$1" >> "$RUNNER_TEMP/sleeps"; }
gh() {
  case "$*" in
    *commits/main*)
      if [[ $SCENARIO == stale ]] || [[ $SCENARIO == moved && -s "$RUNNER_TEMP/sleeps" ]]; then
        printf 'b%.0s' {1..40}; echo
      else
        echo "$GITHUB_SHA"
      fi ;;
    *runs/42/artifacts*)
      echo "kuku-remote-macos-x64-v$VERSION"
      if [[ $SCENARIO == offline ]]; then return 1; fi
      if [[ $SCENARIO == complete ]] || [[ $SCENARIO == arrived && -s "$RUNNER_TEMP/sleeps" ]]; then
        echo "kuku-remote-macos-arm64-v$VERSION"
        echo "kuku-remote-ios-arm64-v$VERSION"
      fi ;;
    *) return 1 ;;
  esac
}
export -f gh sleep

check() {
  : > "$GITHUB_OUTPUT"
  : > "$tmp/sleeps"
  SCENARIO=$1 APPLE_ATTEMPT=$2 bash scripts/community-missing.sh >/dev/null
}
for round in 2 3 4; do
  check missing "$round"
  grep -Fq '"apple":["macos-arm64","ios-arm64"]' "$GITHUB_OUTPUT"
  grep -Fxq 'native=false' "$GITHUB_OUTPUT"
  case "$round" in
    2) label=macos-15-intel ;;
    3) label=macos-26 ;;
    4) label=macos-26-intel ;;
  esac
  grep -Fxq "apple_runner=$label" "$GITHUB_OUTPUT"
  if (( round == 4 )); then [[ $(cat "$tmp/sleeps") == 600 ]]; else test ! -s "$tmp/sleeps"; fi
done
for what in stale complete moved arrived; do
  check "$what" 4
  grep -Fxq apple=false "$GITHUB_OUTPUT"
  if [[ $what == moved || $what == arrived ]]; then
    [[ $(cat "$tmp/sleeps") == 600 ]]
  else
    test ! -s "$tmp/sleeps"
  fi
done
if check offline 2 2>/dev/null; then exit 1; fi
test ! -s "$GITHUB_OUTPUT"
[[ $(cat "$tmp/sleeps") == $'5\n10' ]]
if APPLE_RETRY_MINUTES=0 check missing 4 2>/dev/null; then exit 1; fi
test ! -s "$GITHUB_OUTPUT"
check missing ""
grep -Fxq native=true "$GITHUB_OUTPUT"
echo "PASS: Apple label order, missing-only, delay/recheck, stale main, API failure, native recovery"
