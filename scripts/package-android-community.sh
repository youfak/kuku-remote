#!/usr/bin/env bash
# 仅处理社区包。正式发行仍使用独立的 release.yml 和官方签名验证。
set -euo pipefail
[[ "${KUKU_COMMUNITY_BUILD:-}" == 1 && -z "${KUKU_OFFICIAL_RELEASE:-}" ]] || exit 2
flavor="${KUKU_ANDROID_FLAVOR:?missing Android edition}"
case "$flavor" in
  controller) package=com.kukuvm.remote.oss ;;
  agent|full) package="com.kukuvm.remote.$flavor.oss" ;;
  *) echo "Unknown edition: $flavor" >&2; exit 2 ;;
esac

tools="${ANDROID_HOME:?}/build-tools/35.0.0"
apk_dir=src-tauri/gen/android/app/build/outputs/apk
mapfile -d '' -t candidates < <(find "$apk_dir" -type f -name '*release*.apk' -print0)
if (( ${#candidates[@]} != 1 )); then
  echo "Expected exactly one ARM64 release APK, got ${#candidates[@]}" >&2
  exit 1
fi
apk="${candidates[0]}"
badging="$("$tools/aapt2" dump badging "$apk")"
grep -Fq "package: name='$package'" <<<"$badging" || { echo "Unexpected Android application ID" >&2; exit 1; }
version=$(tr -d '\r' < VERSION)
[[ "$version" =~ ^[0-9]+([.][0-9]+){3}$ ]] || exit 1
grep -Fq "versionName='$version'" <<<"$badging" || { echo "APK version does not match VERSION ($version)" >&2; exit 1; }
grep -Fq "native-code: 'arm64-v8a'" <<<"$badging" || { echo "ARM64 libraries missing" >&2; exit 1; }
if [[ "$flavor" == controller ]]; then
  perms="$("$tools/aapt2" dump permissions "$apk")"
  if grep -E 'BIND_ACCESSIBILITY_SERVICE|SYSTEM_ALERT_WINDOW|REQUEST_INSTALL_PACKAGES|FOREGROUND_SERVICE_MEDIA_PROJECTION|QUERY_ALL_PACKAGES|FOREGROUND_SERVICE_CONNECTED_DEVICE|REQUEST_IGNORE_BATTERY_OPTIMIZATIONS|RECORD_AUDIO' <<<"$perms"; then
    echo "Unexpected host permissions in controller APK" >&2
    exit 1
  fi
fi

umask 077
work="$(mktemp -d "${RUNNER_TEMP:?}/community-apk.XXXXXXXX")"
store="$work/community.jks"
trap 'rm -f -- "$store" "$work/aligned.apk"; rmdir "$work"' EXIT
if [[ -n "${OSS_KEYSTORE_B64:-}${OSS_STORE_PASS:-}${OSS_KEY_ALIAS:-}${OSS_KEY_PASS:-}" ]]; then
  : "${OSS_KEYSTORE_B64:?Missing OSS_ANDROID_KEYSTORE_B64}"
  : "${OSS_STORE_PASS:?Missing OSS_ANDROID_STORE_PASS}"
  : "${OSS_KEY_ALIAS:?Missing OSS_ANDROID_KEY_ALIAS}"
  export OSS_KEY_PASS="${OSS_KEY_PASS:-$OSS_STORE_PASS}"
  printf '%s' "$OSS_KEYSTORE_B64" | base64 --decode > "$store"
  signing=community
else
  # 仅供本次运行安装测试。私钥不缓存、不上传，也不作为正式更新签名。
  echo "::warning::No community signing secrets. Test APKs cannot upgrade across CI runs."
  export OSS_STORE_PASS="$(openssl rand -hex 24)"
  export OSS_KEY_PASS="$OSS_STORE_PASS"
  OSS_KEY_ALIAS=local-test
  keytool -genkeypair -noprompt -storetype JKS -keystore "$store" \
    -storepass:env OSS_STORE_PASS -keypass:env OSS_KEY_PASS -alias "$OSS_KEY_ALIAS" \
    -keyalg RSA -keysize 3072 -validity 365 -dname "CN=Community APK Test"
  signing=test
fi
unset OSS_KEYSTORE_B64
mkdir -p out
dest="out/kuku-remote-$flavor-android-arm64-v$version-$signing.apk"
"$tools/zipalign" -P 16 -f 4 "$apk" "$work/aligned.apk"
"$tools/apksigner" sign --ks "$store" --ks-key-alias "$OSS_KEY_ALIAS" \
  --ks-pass env:OSS_STORE_PASS --key-pass env:OSS_KEY_PASS \
  --out "$dest" "$work/aligned.apk"
"$tools/zipalign" -c -P 16 4 "$dest"
"$tools/apksigner" verify --verbose --print-certs "$dest" | tee out/certificate.txt
(cd out && sha256sum *.apk > SHA256SUMS && sha256sum -c SHA256SUMS)
