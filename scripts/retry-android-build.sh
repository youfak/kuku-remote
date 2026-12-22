#!/usr/bin/env bash
# 仅对 Gradle 下载的瞬时故障退避重试，不重复初始化、签名或上传。
set -euo pipefail
log="$(mktemp "${RUNNER_TEMP:-/tmp}/kuku-gradle.XXXXXXXX")"
trap 'rm -f -- "$log"' EXIT
source_mode=mirror
for attempt in 1 2 3; do
  echo "Android APK build attempt $attempt/3 (buildSrc: $source_mode)"
  if KUKU_GRADLE_SOURCE="$source_mode" "$@" 2>&1 | tee "$log"; then
    exit 0
  else
    status="${PIPESTATUS[0]}"
  fi
  if (( status == 0 )); then exit 1; fi  # tee 失败
  if (( attempt == 3 )) ||
     ! grep -Eiq 'Could not (GET|HEAD|resolve|download|get resource)|Downloading https://services.gradle.org' "$log" ||
     ! grep -Eiq 'status code (429|50[0234])([^0-9]|$)|Too Many Requests|Connect(ion)? timed out|Read timed out|Connection reset|Remote host terminated the handshake' "$log"; then
    exit "$status"
  fi
  # Gradle 遇到传输失败后可能停用整个仓库，不能依赖同一次解析自动回退。
  if grep -Ei 'Could not (GET|HEAD|get resource).*maven-central[.]storage-download[.]googleapis[.]com' "$log" >/dev/null; then
    source_mode=upstream
  else
    source_mode=mirror
  fi
  delay=$((30 * attempt + RANDOM % 10))
  echo "::warning::Transient Gradle download error on attempt $attempt/3. Retrying in ${delay}s."
  sleep "$delay"
done
