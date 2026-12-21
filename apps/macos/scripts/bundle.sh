#!/usr/bin/env bash
# Builds dist/po0-clash.app and dist/po0-clash-macos.zip using the native SwiftUI macOS UI and GoCore.
set -euo pipefail

app_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
root="$(cd "$app_dir/../.." && pwd)"
archs="${ARCHS:-$(uname -m)}"
version="${VERSION:-}"
if [[ -z "$version" && -f "$root/apps/android/app/build.gradle.kts" ]]; then
  version="$(sed -n 's/^ *versionName = "\(.*\)"/\1/p' "$root/apps/android/app/build.gradle.kts" | head -n1)"
fi
version="${version:-8.9.0}"
build_number="${BUILD_NUMBER:-1}"
bundle_id=io.github.yuuukicreation.po0clash
work="$app_dir/.build/bundle"
dist="$app_dir/dist"
app="$dist/po0-clash.app"
export MACOSX_DEPLOYMENT_TARGET=14.0

go_arch() {
  case "$1" in
    arm64) echo arm64 ;;
    x86_64) echo amd64 ;;
    *) echo "unsupported arch: $1" >&2; exit 1 ;;
  esac
}

build_core() {
  local gocore_dir="$root/core-go" out_dir="$app_dir/.gocore" header_dir="$app_dir/Sources/Po0CoreC"
  rm -rf "$out_dir"
  mkdir -p "$out_dir" "$header_dir"
  local libs=() arch out
  for arch in $archs; do
    out="$work/libpo0core-$arch.a"
    (cd "$gocore_dir" && CGO_ENABLED=1 GOOS=darwin GOARCH="$(go_arch "$arch")" \
      go build -trimpath -buildmode=c-archive -o "$out" ./capi)
    libs+=("$out")
    cp "${out%.a}.h" "$header_dir/libpo0core.h"
  done
  lipo -create "${libs[@]}" -output "$out_dir/libpo0core.a"
}

build_mihomo() {
  local src="$root/mihomo/upstream" outs=() arch out
  [[ -f "$src/go.mod" ]] || git -C "$root" submodule update --init --depth 1 mihomo/upstream
  bash "$root/mihomo/patches/apply.sh" "$src"
  local tag
  tag="$(git -C "$src" describe --tags --always 2>/dev/null || echo unknown)"
  for arch in $archs; do
    out="$work/mihomo-$arch"
    (cd "$src" && CGO_ENABLED=0 GOOS=darwin GOARCH="$(go_arch "$arch")" go build -trimpath \
      -ldflags "-s -w -X github.com/metacubex/mihomo/constant.Version=$tag" -tags with_gvisor -o "$out" .)
    outs+=("$out")
  done
  lipo -create "${outs[@]}" -output "$work/mihomo"
}

make_icon() {
  local set="$work/AppIcon.iconset" src="$app_dir/Resources/AppIcon.png" size
  rm -rf "$set"
  mkdir -p "$set"
  for size in 16 32 128 256 512; do
    sips -z "$size" "$size" "$src" --out "$set/icon_${size}x${size}.png" >/dev/null
    sips -z $((size * 2)) $((size * 2)) "$src" --out "$set/icon_${size}x${size}@2x.png" >/dev/null
  done
  iconutil -c icns "$set" -o "$1"
}

build_app() {
  local bins=() arch bin_dir
  for arch in $archs; do
    swift build --package-path "$app_dir" -c release --arch "$arch" --product po0-clash
    bin_dir="$(swift build --package-path "$app_dir" -c release --arch "$arch" --show-bin-path)"
    bins+=("$bin_dir/po0-clash")
  done

  plutil -lint "$app_dir"/Resources/*.lproj/Localizable.* >/dev/null
  rm -rf "$app"
  mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
  lipo -create "${bins[@]}" -output "$app/Contents/MacOS/po0-clash"
  cp "$work/mihomo" "$app/Contents/MacOS/mihomo"
  cp "$app_dir/Resources/Info.plist" "$app/Contents/Info.plist"
  plutil -replace CFBundleShortVersionString -string "$version" "$app/Contents/Info.plist"
  plutil -replace CFBundleVersion -string "$build_number" "$app/Contents/Info.plist"
  cp -R "$app_dir"/Resources/*.lproj "$app/Contents/Resources/"
  cp "$app_dir"/Resources/MenuBarIcon*.png "$app/Contents/Resources/"
  make_icon "$app/Contents/Resources/AppIcon.icns"

  codesign --force --sign - "$app/Contents/MacOS/mihomo"
  codesign --force --sign - --identifier "$bundle_id" "$app"
  codesign --verify --strict "$app"
  rm -f "$dist/po0-clash-macos.zip"
  ditto -c -k --keepParent "$app" "$dist/po0-clash-macos.zip"
}

mkdir -p "$work" "$dist"
build_core
build_mihomo
build_app
echo "built $app ($version, $archs)"
