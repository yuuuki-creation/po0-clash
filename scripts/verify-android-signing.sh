#!/usr/bin/env bash
set -euo pipefail

tools="${ANDROID_HOME:?}/build-tools/36.0.0"
expected=f506d53d0ae72384c512b603b44a9c837a14acc30c5809075732500a40d65766
(( $# > 0 )) || exit 1
for apk in "$@"; do
  certs=$("$tools/apksigner" verify --print-certs "$apk")
  last_v1_only_api=23
  schemes=$("$tools/apksigner" verify --min-sdk-version "$last_v1_only_api" --verbose "$apk")
  for version in 1 2 3; do
    grep -Eq "^Verified using v$version scheme .*: true$" <<< "$schemes" || {
      echo "Missing or invalid v$version signature in $apk" >&2
      exit 1
    }
  done
  digest=$(awk '/^Signer #[0-9]+ certificate SHA-256 digest:/ { print $NF }' <<< "$certs")
  manifest=$("$tools/aapt" dump badging "$apk")
  package=$(sed -n "s/^package: name='\([^']*\)'.*/\1/p" <<< "$manifest")
  if [[ "$digest" != "$expected" || "$package" != io.github.yuuukicreation.po0clash ]]; then
    echo "Unexpected po0-clash signing certificate or application ID in $apk" >&2
    exit 1
  fi
  echo "Verified $apk ($package, SHA-256 $digest)"
done
