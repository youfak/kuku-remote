#!/usr/bin/env bash
# 离线测试：只使用假 SDK、占位数据与临时目录，不生成或读取签名密钥。
set -euo pipefail
script="$(cd "$(dirname "$0")" && pwd)/package-android-community.sh"
root="$(mktemp -d)"
trap 'rm -rf -- "$root"' EXIT
export KUKU_COMMUNITY_BUILD=1 KUKU_ANDROID_FLAVOR=full ANDROID_HOME="$root/sdk"
unset KUKU_OFFICIAL_RELEASE REQUIRE_ANDROID_SIGNING OSS_CERT_SHA256
unset OSS_KEYSTORE_B64 OSS_STORE_PASS OSS_KEY_ALIAS OSS_KEY_PASS
tools="$ANDROID_HOME/build-tools/35.0.0"
mkdir -p "$tools"
export PATH="$tools:$PATH"
cat > "$tools/aapt2" <<'EOF'
#!/usr/bin/env bash
[[ -z "${OSS_KEYSTORE_B64:-}${OSS_STORE_PASS:-}${OSS_KEY_PASS:-}" ]] || exit 1
echo "package: name='com.kukuvm.remote.full.oss' versionName='1.2.3.004'"
echo "native-code: 'arm64-v8a'"
EOF
cat > "$tools/zipalign" <<'EOF'
#!/usr/bin/env bash
if [[ "$1" != -c ]]; then cp "${@: -2:1}" "${@: -1}"; fi
EOF
cat > "$tools/keytool" <<'EOF'
#!/usr/bin/env bash
echo "test-only" > "$6"
EOF
cat > "$tools/apksigner" <<'EOF'
#!/usr/bin/env bash
set -eu
if [[ "$1" == sign ]]; then
  [[ -s "$3" && "$7" == env:OSS_STORE_PASS && "$9" == env:OSS_KEY_PASS ]]
  [[ "$OSS_KEY_PASS" == "${EXPECTED_PASSWORD:-$OSS_STORE_PASS}" ]]
  cp "${@: -1}" "${@: -2:1}"
else
  [[ -z "${OSS_KEYSTORE_B64:-}${OSS_STORE_PASS:-}${OSS_KEY_PASS:-}" ]] || exit 1
  echo "Verifies"
  echo "Signer #${SIGNER_NUMBER:-1} certificate SHA-256 digest: $digest"
  if [[ -n "${MULTIPLE:-}" ]]; then echo "Signer #2 certificate SHA-256 digest: $digest"; fi
fi
EOF
chmod +x "$tools"/*
export digest="$(printf 'ab%.0s' {1..32})"
secrets=(OSS_KEYSTORE_B64=ZmFrZQ== OSS_STORE_PASS=fake-store OSS_KEY_ALIAS=fake)

check() (
  name=$1 expected=$2
  shift 2
  mkdir "$root/$name"
  cd "$root/$name"
  export RUNNER_TEMP="$PWD"
  apk=src-tauri/gen/android/app/build/outputs/apk
  mkdir -p "$apk"
  echo "fake APK" > "$apk/full-release.apk"
  echo 1.2.3.004 > VERSION
  if env "$@" bash "$script" > log 2>&1; then
    [[ "$expected" != fail && -s "out/kuku-remote-full-android-arm64-v1.2.3.004-$expected.apk" ]]
    (cd out && grep -q ' [ *]certificate\.txt$' SHA256SUMS && sha256sum -c SHA256SUMS >/dev/null)
  else
    [[ "$expected" == fail ]] || { cat log; exit 1; }
    ! compgen -G 'out/*.apk' >/dev/null || exit 1
  fi
  ! compgen -G 'community-apk.*' >/dev/null || exit 1
  echo "PASS: $name"
)
check strict-missing fail REQUIRE_ANDROID_SIGNING=true
check unknown-mode fail REQUIRE_ANDROID_SIGNING=yes
check partial fail OSS_KEY_ALIAS=fake
check test-mode test REQUIRE_ANDROID_SIGNING=false
check persistent community "${secrets[@]}" REQUIRE_ANDROID_SIGNING=true
check pinned community "${secrets[@]}" OSS_CERT_SHA256="$(printf 'AB:%.0s' {1..31})AB" OSS_KEY_PASS=fake-key EXPECTED_PASSWORD=fake-key
check missing-key fail OSS_CERT_SHA256="$digest"
check invalid-pin fail "${secrets[@]}" OSS_CERT_SHA256='zz'
check wrong-pin fail "${secrets[@]}" OSS_CERT_SHA256="${digest//a/f}"
check invalid-signer fail "${secrets[@]}" SIGNER_NUMBER=2
check multiple-signers fail "${secrets[@]}" MULTIPLE=1
