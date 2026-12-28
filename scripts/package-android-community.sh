#!/usr/bin/env bash
# 仅处理社区包。正式发行仍使用独立的 release.yml 和官方签名验证。
set -euo pipefail
set +x
[[ "${KUKU_COMMUNITY_BUILD:-}" == 1 && -z "${KUKU_OFFICIAL_RELEASE:-}" ]] || exit 2
# 仅签名工具需要密码；检查包名、版本等子进程不继承凭据。
export -n OSS_KEYSTORE_B64 OSS_STORE_PASS OSS_KEY_ALIAS OSS_KEY_PASS
require_signing="${REQUIRE_ANDROID_SIGNING:-false}"
case "$require_signing" in
  true|false) ;;
  *) echo "REQUIRE_ANDROID_SIGNING must be true or false" >&2; exit 2 ;;
esac
pin="${OSS_CERT_SHA256:-}"
if [[ -n "$pin" ]]; then
  if [[ ! "$pin" =~ ^[[:xdigit:]]{64}$ && ! "$pin" =~ ^([[:xdigit:]]{2}:){31}[[:xdigit:]]{2}$ ]]; then
    echo "Invalid OSS_ANDROID_CERT_SHA256 certificate fingerprint" >&2
    exit 2
  fi
  pin="${pin//:/}"
fi
signing=test
if [[ "$require_signing" == true || -n "$pin" || -n "${OSS_KEYSTORE_B64:-}${OSS_STORE_PASS:-}${OSS_KEY_ALIAS:-}${OSS_KEY_PASS:-}" ]]; then
  : "${OSS_KEYSTORE_B64:?Missing OSS_ANDROID_KEYSTORE_B64}"
  : "${OSS_STORE_PASS:?Missing OSS_ANDROID_STORE_PASS}"
  : "${OSS_KEY_ALIAS:?Missing OSS_ANDROID_KEY_ALIAS}"
  OSS_KEY_PASS="${OSS_KEY_PASS:-$OSS_STORE_PASS}"
  signing=community
fi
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
trap 'rm -f -- "$store" "$work/aligned.apk" "$work/signed.apk" "$work/signed.apk.idsig" "$work/certificate.txt"; rmdir "$work"' EXIT
"$tools/zipalign" -P 16 -f 4 "$apk" "$work/aligned.apk"
if [[ "$signing" == community ]]; then
  printf '%s' "$OSS_KEYSTORE_B64" | base64 --decode > "$store"
  unset OSS_KEYSTORE_B64
  [[ -s "$store" ]] || { echo "Empty community keystore" >&2; exit 1; }
else
  # 仅供本次运行安装测试。私钥不缓存、不上传，也不作为正式更新签名。
  echo "::warning::No community signing secrets. Test APKs cannot upgrade across CI runs."
  OSS_STORE_PASS="$(openssl rand -hex 24)"
  export OSS_STORE_PASS
  export OSS_KEY_PASS="$OSS_STORE_PASS"
  OSS_KEY_ALIAS=local-test
  keytool -genkeypair -noprompt -storetype JKS -keystore "$store" \
    -storepass:env OSS_STORE_PASS -keypass:env OSS_KEY_PASS -alias "$OSS_KEY_ALIAS" \
    -keyalg RSA -keysize 3072 -validity 365 -dname "CN=Community APK Test"
fi
export OSS_STORE_PASS OSS_KEY_PASS
"$tools/apksigner" sign --ks "$store" --ks-key-alias "$OSS_KEY_ALIAS" \
  --ks-pass env:OSS_STORE_PASS --key-pass env:OSS_KEY_PASS \
  --out "$work/signed.apk" "$work/aligned.apk"
unset OSS_STORE_PASS OSS_KEY_PASS OSS_KEY_ALIAS
rm -f -- "$store"
"$tools/zipalign" -c -P 16 4 "$work/signed.apk"
"$tools/apksigner" verify --verbose --print-certs "$work/signed.apk" > "$work/certificate.txt"
mapfile -t digests < <(grep -E '^Signer #[0-9]+ certificate SHA-256 digest:' "$work/certificate.txt")
if (( ${#digests[@]} != 1 )) || [[ ! "${digests[0]}" =~ ^"Signer #1 certificate SHA-256 digest: "([[:xdigit:]]{64})$ ]]; then
  echo "Expected exactly one APK signing certificate SHA-256 digest" >&2
  exit 1
fi
digest="${BASH_REMATCH[1]}"
if [[ -n "$pin" && "${digest,,}" != "${pin,,}" ]]; then
  echo "APK signing certificate does not match OSS_ANDROID_CERT_SHA256" >&2
  exit 1
fi

# 校验全部通过后再向上传目录写入社区包。
mkdir -p out
dest="kuku-remote-$flavor-android-arm64-v$version-$signing.apk"
mv "$work/signed.apk" "out/$dest"
mv "$work/certificate.txt" out/certificate.txt
echo "Android signing: $signing; SHA-256: $digest"
(cd out && sha256sum "$dest" certificate.txt > SHA256SUMS && sha256sum -c SHA256SUMS)
