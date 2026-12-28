#!/usr/bin/env bash
set -euo pipefail

# Build KuKu Remote cleanly with ALL KuKu Cloud / cloud-account code stripped at compile time.
# Preserves LAN direct discovery, Direct IP:Port/IPv6/Overlay, Self-Hosted Relay (`kuku-relay`),
# Private Cloud, KRP v1 E2EE, local security controls, hosting, terminal, and file transfer.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"

TARGET="all"
PROFILE="release"
BUNDLE_PROFILE="${KUKU_BUNDLE_PROFILE:-offline-full}"
SKIP_PLUGIN_FETCH=0

usage() {
  cat <<'EOF'
Usage: build-self-hosted.sh [OPTIONS]

Build self-hosted / cloud-free binaries and frontend bundles of KuKu Remote:
  - Rust: Cargo `--no-default-features` (omits the `cloud` feature)
  - Web/UI: `KUKU_ENABLE_CLOUD=0` & `VITE_KUKU_CLOUD=0` (`__KUKU_CLOUD_ENABLED__=false`)

Options:
  --target <name>       One of: agent, cli, lite, desktop, web, all (default: all)
  --profile <mode>      Plugin bundle profile: offline-full, minimal, store (default: offline-full)
  --skip-plugin-fetch   Skip running scripts/fetch-official-plugins.mjs
  --debug               Build unoptimized debug artifacts instead of release
  -h, --help            Show this help message

Examples:
  bash scripts/build-self-hosted.sh --target agent
  bash scripts/build-self-hosted.sh --target lite
  bash scripts/build-self-hosted.sh --target web
  bash scripts/build-self-hosted.sh --target all
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --target)
      [[ $# -ge 2 ]] || { echo "Missing value for --target" >&2; exit 1; }
      TARGET="$2"
      shift 2
      ;;
    --profile)
      [[ $# -ge 2 ]] || { echo "Missing value for --profile" >&2; exit 1; }
      BUNDLE_PROFILE="$2"
      shift 2
      ;;
    --skip-plugin-fetch)
      SKIP_PLUGIN_FETCH=1
      shift
      ;;
    --debug)
      PROFILE="debug"
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Unknown argument: $1" >&2
      usage >&2
      exit 1
      ;;
  esac
done

export KUKU_ENABLE_CLOUD=0
export VITE_KUKU_CLOUD=0
export KUKU_BUNDLE_PROFILE="$BUNDLE_PROFILE"

fetch_official_plugins() {
  if [[ "$SKIP_PLUGIN_FETCH" == "1" ]]; then
    echo "[self-hosted] Skipping official plugin fetch (--skip-plugin-fetch)."
    return 0
  fi
  echo "[self-hosted] Fetching official plugins (profile=${BUNDLE_PROFILE})..."
  node "$ROOT_DIR/scripts/fetch-official-plugins.mjs" --profile "$BUNDLE_PROFILE"
}

CARGO_PROFILE_ARGS=()
if [[ "$PROFILE" == "release" ]]; then
  CARGO_PROFILE_ARGS=(--release)
fi

run_tsc() {
  if [[ -x "$ROOT_DIR/node_modules/.bin/tsc" ]]; then
    (cd "$ROOT_DIR" && ./node_modules/.bin/tsc --noEmit)
  else
    pnpm --dir "$ROOT_DIR" exec tsc --noEmit
  fi
}

run_vite() {
  if [[ -x "$ROOT_DIR/node_modules/.bin/vite" ]]; then
    (cd "$ROOT_DIR" && KUKU_ENABLE_CLOUD=0 VITE_KUKU_CLOUD=0 KUKU_BUNDLE_PROFILE="$BUNDLE_PROFILE" ./node_modules/.bin/vite "$@")
  else
    (cd "$ROOT_DIR" && KUKU_ENABLE_CLOUD=0 VITE_KUKU_CLOUD=0 KUKU_BUNDLE_PROFILE="$BUNDLE_PROFILE" pnpm exec vite "$@")
  fi
}

build_agent() {
  echo "[self-hosted] Building cloud-free kuku-remote-agent ($PROFILE)..."
  cargo build \
    --manifest-path "$ROOT_DIR/agent-cli/Cargo.toml" \
    "${CARGO_PROFILE_ARGS[@]}" \
    --no-default-features
}

build_cli() {
  echo "[self-hosted] Building cloud-free kuku-remote-cli ($PROFILE)..."
  cargo build \
    --manifest-path "$ROOT_DIR/cli/Cargo.toml" \
    "${CARGO_PROFILE_ARGS[@]}" \
    --no-default-features
}

build_lite() {
  echo "[self-hosted] Building cloud-free kuku-remote-lite ($PROFILE)..."
  cargo build \
    --manifest-path "$ROOT_DIR/src-lite/Cargo.toml" \
    "${CARGO_PROFILE_ARGS[@]}" \
    --no-default-features \
    --features h264-decode
}

build_web() {
  fetch_official_plugins
  echo "[self-hosted] Building cloud-free Web controller bundle -> dist-web/..."
  run_tsc
  run_vite build --config vite.web.config.ts
}

build_desktop() {
  fetch_official_plugins
  echo "[self-hosted] Building cloud-free Desktop UI (dist/) + kuku-remote-app ($PROFILE)..."
  run_tsc
  run_vite build
  cargo build \
    --manifest-path "$ROOT_DIR/src-tauri/Cargo.toml" \
    "${CARGO_PROFILE_ARGS[@]}" \
    --no-default-features \
    --features flavor-full
  echo "[self-hosted] Tip: for a packaged Tauri installer (.dmg/.exe/.deb), run:"
  echo "  KUKU_ENABLE_CLOUD=0 VITE_KUKU_CLOUD=0 pnpm --dir \"$ROOT_DIR\" tauri build -- --no-default-features --features flavor-full"
}

case "$TARGET" in
  agent)
    build_agent
    ;;
  cli)
    build_cli
    ;;
  lite)
    build_lite
    ;;
  web)
    build_web
    ;;
  desktop)
    build_desktop
    ;;
  all)
    build_agent
    build_cli
    build_lite
    build_web
    build_desktop
    ;;
  *)
    echo "Invalid --target '$TARGET'. Expected: agent|cli|lite|desktop|web|all" >&2
    exit 1
    ;;
esac

echo "[self-hosted] Completed target='$TARGET' profile='$PROFILE' with KuKu Cloud compiled out."
