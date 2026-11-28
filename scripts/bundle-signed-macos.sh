#!/usr/bin/env bash
set -euo pipefail

target=$1
platform=$2
version=$3
case "$platform" in
  macos-arm64) arch=aarch64 ;;
  macos-x64) arch=x64 ;;
  *) printf 'Unsupported macOS platform: %s\n' "$platform" >&2; exit 1 ;;
esac
if [[ ! "$APPLE_TEAM_ID" =~ ^[A-Z0-9]{10}$ || "$APPLE_SIGNING_IDENTITY" != "Developer ID Application:"* ]]; then
  printf 'Configure a Developer ID Application identity and its 10-character Apple Team ID.\n' >&2
  exit 1
fi

umask 077
private=$(mktemp -d "$RUNNER_TEMP/qd-mac-sign.XXXXXX")
mount=''
cleanup() {
  rm -f "$private/AuthKey.p8" "$private/signing.json"
  if [[ -n "$mount" ]]; then hdiutil detach "$mount" >/dev/null || return; fi
  if [[ -d "$private/mount" ]]; then rmdir "$private/mount"; fi
  rmdir "$private"
}
trap cleanup EXIT
export APPLE_API_KEY_PATH="$private/AuthKey.p8"
printf '%s\n' "$APPLE_API_KEY_P8" > "$APPLE_API_KEY_PATH"
unset APPLE_API_KEY_P8
python - "$private/signing.json" <<'PY'
import json
import os
import sys
from pathlib import Path
Path(sys.argv[1]).write_text(json.dumps({"bundle": {"macOS": {
    "signingIdentity": os.environ["APPLE_SIGNING_IDENTITY"],
}}}), encoding="utf-8")
PY

npm run tauri -- bundle --ci --target "$target" --bundles app,dmg --config "$private/signing.json"
unset APPLE_CERTIFICATE APPLE_CERTIFICATE_PASSWORD
dmg="src-tauri/target/$target/release/bundle/dmg/QuickDownload_${version}_${arch}.dmg"
requirement="=anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"$APPLE_TEAM_ID\""
codesign --verify --test-requirement "$requirement" "$dmg"
if ! xcrun stapler validate "$dmg" >/dev/null 2>&1; then
  xcrun notarytool submit "$dmg" --key "$APPLE_API_KEY_PATH" --key-id "$APPLE_API_KEY" \
    --issuer "$APPLE_API_ISSUER" --wait --timeout 45m
  xcrun stapler staple "$dmg"
fi
xcrun stapler validate "$dmg"
hdiutil verify "$dmg"

mkdir "$private/mount"
hdiutil attach -readonly -nobrowse -mountpoint "$private/mount" "$dmg"
mount="$private/mount"
test "$(readlink "$mount/Applications")" = /Applications
app="$mount/QuickDownload.app"
python scripts/verify-macos-bundle.py "$app" --target "$platform" --version "$version"
codesign --verify --test-requirement "$requirement" "$app"
xcrun stapler validate "$app"

artifacts="$RUNNER_TEMP/quickdownload-signed"
mkdir -p "$artifacts"
cp "$dmg" "$artifacts/QuickDownload-$version-macOS-${platform#macos-}.dmg"
