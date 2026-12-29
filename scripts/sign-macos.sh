#!/usr/bin/env bash
# Sign a macOS app (or a .dmg) with Halyard's choice of identity, then verify it.
#
#   scripts/sign-macos.sh <Halyard.app | file.dmg>
#   scripts/sign-macos.sh --kind      # only say which: developer-id, self-signed or adhoc
#
# The identity, in this order:
#   1. SIGN_IDENTITY, if set (a "Developer ID Application: …" name or hash; "-" is ad-hoc)
#   2. the "Halyard Self-Signed" certificate, if a keychain has it
#      (scripts/make-signing-cert.sh makes it, once)
#   3. ad-hoc, with a warning: permissions do not survive an update to such a build
# The hardened runtime and a timestamp are for any other identity than the self-signed one and
# ad-hoc, which is meant to be a Developer ID.
# SIGN_KEYCHAIN (an absolute path) looks only in that keychain instead of the search list.
set -euo pipefail

name="Halyard Self-Signed"
keychain="${SIGN_KEYCHAIN:-}"
if [ -n "$keychain" ] && [[ "$keychain" != /* ]]; then
  # `security` would look for a relative name in ~/Library/Keychains.
  echo "SIGN_KEYCHAIN must be an absolute path: $keychain" >&2
  exit 2
fi
if [ $# -ne 1 ]; then
  echo "usage: $0 <app or dmg> | --kind" >&2
  exit 2
fi

# The SHA-1 hashes of the self-signed identities. Without -v: it is not a "valid" identity,
# as nobody trusts it, but codesign signs with it all the same.
found=$(security find-identity -p codesigning ${keychain:+"$keychain"} |
  sed -n "s/^ *[0-9]*) \([0-9A-F]\{40\}\) \"$name\".*/\1/p" | sort -u)

identity="${SIGN_IDENTITY:-}"
if [ -z "$identity" ]; then
  if [ -z "$found" ]; then
    identity="-"
  elif [ "$(echo "$found" | wc -l)" -gt 1 ]; then
    echo "there are several \"$name\" certificates; delete all but the one in use, or set SIGN_IDENTITY to its hash:" >&2
    echo "$found" >&2
    exit 1
  else
    identity="$found"
  fi
fi

if [ "$identity" = "-" ]; then
  kind=adhoc
elif [ "$identity" = "$name" ] || grep -qixF -- "$identity" <<<"$found"; then
  kind=self-signed
else
  kind=developer-id
fi

if [ "$1" = "--kind" ]; then
  echo "$kind"
  exit 0
fi

target="$1"
deep=""
[ -d "$target" ] && deep="--deep"

case "$kind" in
  adhoc)
    echo "warning: signing ad-hoc. macOS takes each such build for a new app: Accessibility and" >&2
    echo "warning: Screen Recording permissions will not survive an update to this build." >&2
    echo "warning: See \"Signing\" in docs/packaging.md." >&2
    codesign --force $deep --sign - "$target"
    ;;
  self-signed)
    if ! codesign --force $deep ${keychain:+--keychain "$keychain"} --sign "$identity" "$target"; then
      echo "signing with \"$name\" failed. An expired certificate gives \"no identity found\";" >&2
      echo "see \"Signing\" in docs/packaging.md." >&2
      exit 1
    fi
    ;;
  developer-id)
    codesign --force $deep --options runtime --timestamp \
      ${keychain:+--keychain "$keychain"} --sign "$identity" "$target"
    ;;
esac
codesign --verify --strict $deep "$target"
