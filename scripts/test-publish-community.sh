#!/usr/bin/env bash
set -euo pipefail
script="$(cd "$(dirname "$0")" && pwd)/publish-community.sh"
root=$(mktemp -d)
trap 'rm -rf -- "$root"' EXIT
cd "$root"
export GITHUB_REF=refs/heads/main GITHUB_REPOSITORY=youfak/kuku-remote GITHUB_SHA=abc
export GITHUB_RUN_NUMBER=7 GITHUB_RUN_ATTEMPT=1 GITHUB_RUN_ID=888
export GITHUB_STEP_SUMMARY="$root/summary" GITHUB_SERVER_URL=https://github.com
export VERSION=0.1.9.050 TARGET=all BASE_RUN="" TIP=abc
echo "$VERSION" > VERSION
mkdir release
echo fixture > release/SHA256SUMS
: > missing.txt
gh() {
  case "$1" in
    api) [[ "$TIP" != offline ]] || return 1; echo "$TIP" ;;
    release) echo "$*" > called ;;
    *) exit 1 ;;
  esac
}
export -f gh
bash "$script"
grep -F 'community-v0.1.9.050-r7-a1' called
grep -q ' --latest ' called
TARGET=macos-arm64 bash "$script"
grep -q ' --prerelease --latest=false ' called
BASE_RUN=123 TARGET=macos-arm64 bash "$script"
grep -q ' --latest ' called
echo ios-arm64 > missing.txt
bash "$script"
grep -q ' --prerelease --latest=false ' called
: > called
TIP=newer bash "$script"
test ! -s called
if TIP=offline bash "$script"; then exit 1; fi
test ! -s called
echo 'PASS: full, supplement, repaired, incomplete, stale, API failure'
