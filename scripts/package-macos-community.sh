#!/usr/bin/env bash
set -euo pipefail

[[ "${KUKU_COMMUNITY_BUILD:-}" == 1 && -z "${KUKU_OFFICIAL_RELEASE:-}" ]] || exit 2
case "${PLATFORM:-}" in
  macos-arm64) target=aarch64-apple-darwin; arch=arm64 ;;
  macos-x64)   target=x86_64-apple-darwin;  arch=x86_64 ;;
  *) echo "Expected PLATFORM=macos-arm64 or macos-x64" >&2; exit 2 ;;
esac
test -s dist/index.html

# 只指定目标三元组，保持 Node、构建脚本和过程宏使用宿主架构。
echo "Building $PLATFORM on $(uname -m) for $target"
rustup target add "$target"
./node_modules/.bin/tauri build --bundles app --target "$target" \
  --config '{"build":{"beforeBuildCommand":""}}' -- --locked
cargo build --release --locked --target "$target" -p kuku-remote-lite -p kuku-cli

release="target/$target/release"
bundle="$release/bundle/macos"
app='KuKu Remote.app'
for binary in "$bundle/$app/Contents/MacOS/kuku-remote-app" \
              "$release/kuku-remote-lite" "$release/kuku"; do
  actual=$(lipo -archs "$binary")
  if [[ "$actual" != "$arch" ]]; then
    echo "$binary: expected $arch, got $actual" >&2
    exit 1
  fi
done

app_archive="KuKu-Remote-$PLATFORM.app.tar.gz"
cli_archive="kuku-lite-cli-$PLATFORM.tar.gz"
out="${OUTPUT_DIR:-out}"
mkdir -p "$out"
tar -czf "$out/$app_archive" -C "$bundle" "$app"
tar -czf "$out/$cli_archive" -C "$release" kuku-remote-lite kuku
cd "$out"
shasum -a 256 "$app_archive" "$cli_archive" > SHA256SUMS
