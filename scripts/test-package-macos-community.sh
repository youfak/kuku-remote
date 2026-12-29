#!/usr/bin/env bash
# 离线模拟构建和架构检查；真实执行 tar 及 SHA-256，检查发布包布局。
set -euo pipefail
script="$(cd "$(dirname "$0")" && pwd)/package-macos-community.sh"
root=$(mktemp -d)
trap 'rm -rf -- "$root"' EXIT
export KUKU_COMMUNITY_BUILD=1
unset KUKU_OFFICIAL_RELEASE

rustup() { [[ "$*" == "target add $triple" ]]; }
cargo() {
  [[ " $* " == *" --target $triple "* ]] || return 1
  echo "$expected" > "target/$triple/release/kuku-remote-lite"
  echo "$expected" > "target/$triple/release/kuku"
}
lipo() {
  [[ "$1" == -archs ]] || return 1
  if [[ "${2##*/}" == "$wrong" ]]; then echo "$host"; else cat "$2"; fi
}
uname() { echo "$host"; }
export -f rustup cargo lipo uname
if ! command -v shasum >/dev/null; then
  shasum() { shift 2; sha256sum "$@"; }
  export -f shasum
fi

check() (
  export PLATFORM="$1" triple="$2" expected="$3" host="$4" wrong="${5:-}"
  export OUTPUT_DIR="out/$PLATFORM"
  mkdir "$root/$PLATFORM-$wrong"
  cd "$root/$PLATFORM-$wrong"
  mkdir -p dist node_modules/.bin
  echo html > dist/index.html
  cat > node_modules/.bin/tauri <<'EOF'
#!/usr/bin/env bash
set -eu
[[ " $* " == *" --target $triple "* ]]
bin="target/$triple/release/bundle/macos/KuKu Remote.app/Contents/MacOS"
mkdir -p "$bin"
echo "$expected" > "$bin/kuku-remote-app"
EOF
  chmod +x node_modules/.bin/tauri
  if [[ -n "$wrong" ]]; then
    if bash "$script" > log 2>&1; then exit 1; fi
    grep -Fq "$wrong: expected $expected, got $host" log
    [[ ! -e out ]]
    echo "PASS: rejected $wrong on $host"
    exit
  fi
  bash "$script"
  cd "$OUTPUT_DIR"
  [[ $(wc -l < SHA256SUMS) -eq 2 ]]
  shasum -a 256 -c SHA256SUMS
  tar -tzf "KuKu-Remote-$PLATFORM.app.tar.gz" | grep -Fx 'KuKu Remote.app/Contents/MacOS/kuku-remote-app'
  [[ $(tar -tzf "kuku-lite-cli-$PLATFORM.tar.gz") == $'kuku-remote-lite\nkuku' ]]
)

check macos-arm64 aarch64-apple-darwin arm64 x86_64
check macos-x64 x86_64-apple-darwin x86_64 arm64
for binary in kuku-remote-app kuku-remote-lite kuku; do
  check macos-arm64 aarch64-apple-darwin arm64 x86_64 "$binary"
done
