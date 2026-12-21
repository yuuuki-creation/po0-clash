#!/usr/bin/env bash
# Builds libpo0core.so for one Android ABI: build_android.sh <abi> <jniLibs dir> [min api]
set -euo pipefail

abi=$1
out=$2
api=${3:-26}
here=$(cd "$(dirname "$0")/.." && pwd)
ndk=${ANDROID_NDK_HOME:?ANDROID_NDK_HOME is not set}
bin="$ndk/toolchains/llvm/prebuilt/$(uname -s | tr '[:upper:]' '[:lower:]')-x86_64/bin"

goarm=
case $abi in
  arm64-v8a) goarch=arm64 cc=aarch64-linux-android$api-clang ;;
  armeabi-v7a) goarch=arm goarm=7 cc=armv7a-linux-androideabi$api-clang ;;
  x86_64) goarch=amd64 cc=x86_64-linux-android$api-clang ;;
  *) echo "unsupported ABI: $abi" >&2; exit 1 ;;
esac

mkdir -p "$out/$abi"
CGO_ENABLED=1 GOOS=android GOARCH=$goarch GOARM=$goarm CC="$bin/$cc" \
  go build -C "$here" -trimpath -buildmode=c-shared \
  -ldflags "-s -w -extldflags=-Wl,-z,max-page-size=16384" \
  -o "$out/$abi/libpo0core.so" ./capi
rm -f "$out/$abi/libpo0core.h"
