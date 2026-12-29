#!/usr/bin/env bash
# The signing certificate in the macOS job of .github/workflows/build.yml.
#
#   scripts/ci-signing-keychain.sh import       # from MACOS_CERT_P12 and MACOS_CERT_PASSWORD
#   scripts/ci-signing-keychain.sh check <app>  # print and check its designated requirement
#   scripts/ci-signing-keychain.sh delete       # the temporary keychain
#
# `import` puts the certificate in a keychain of its own in RUNNER_TEMP and sets SIGN_IDENTITY
# and SIGN_KEYCHAIN for the later steps (GITHUB_ENV), for scripts/sign-macos.sh. Without the
# secrets it only warns, and the build is signed ad-hoc.
set -euo pipefail
umask 077

: "${RUNNER_TEMP:?}"
keychain="$RUNNER_TEMP/halyard-signing.keychain-db"

# One command through `security -i`, so that passwords are no arguments of a process. (It
# exits with the status of its last command only, hence one at a time.)
secure() {
  local line="" arg
  for arg in "$@"; do
    arg=${arg//\\/\\\\}
    line+="\"${arg//\"/\\\"}\" "
  done
  printf '%s\n' "$line" | security -i
}

case "${1:-}" in
  import)
    : "${GITHUB_ENV:?}"
    if [ -z "${MACOS_CERT_P12:-}" ] && [ -z "${MACOS_CERT_PASSWORD:-}" ]; then
      echo "::warning::No signing certificate (secrets MACOS_CERT_P12 and MACOS_CERT_PASSWORD): this macOS build is signed ad-hoc, and users lose Accessibility and Screen Recording permissions when they update to it. See docs/packaging.md, Signing."
      exit 0
    fi
    if [ -z "${MACOS_CERT_P12:-}" ] || [ -z "${MACOS_CERT_PASSWORD:-}" ]; then
      echo "::error::Only one of the secrets MACOS_CERT_P12 and MACOS_CERT_PASSWORD is set."
      exit 1
    fi
    tmp=$(mktemp -d "$RUNNER_TEMP/signing.XXXXXX")
    trap 'rm -rf "$tmp"' EXIT
    printf '%s' "$MACOS_CERT_P12" | base64 --decode >"$tmp/cert.p12"
    password=$(/usr/bin/openssl rand -hex 24)
    secure create-keychain -p "$password" "$keychain"
    secure set-keychain-settings -lut 3600 "$keychain"
    secure unlock-keychain -p "$password" "$keychain"
    secure import "$tmp/cert.p12" -k "$keychain" -f pkcs12 -P "$MACOS_CERT_PASSWORD" \
      -T /usr/bin/codesign >/dev/null
    # Without this codesign asks in a window nobody sees. (It prints the key's attributes.)
    secure set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$password" "$keychain" >/dev/null
    # In the search list too: codesign looks there for the chain of a Developer ID.
    list=("$keychain")
    while IFS= read -r line; do
      line=${line#*\"}
      list+=("${line%\"}")
    done < <(security list-keychains -d user)
    security list-keychains -d user -s "${list[@]}"

    identity=$(security find-identity -p codesigning "$keychain" |
      sed -n 's/^ *[0-9]*) \([0-9A-F]\{40\}\) .*/\1/p' | sort -u)
    if [ "$(grep -c . <<<"$identity")" != 1 ]; then
      echo "::error::MACOS_CERT_P12 must hold exactly one code signing identity."
      exit 1
    fi
    {
      echo "SIGN_IDENTITY=$identity"
      echo "SIGN_KEYCHAIN=$keychain"
    } >>"$GITHUB_ENV"
    echo "Signing with identity $identity."
    ;;
  check)
    app="${2:?usage: $0 check <app>}"
    requirement=$(codesign -d -r- "$app" 2>/dev/null | grep 'designated =>')
    echo "$requirement"
    if [ -n "${SIGN_IDENTITY:-}" ] && [[ "$requirement" == *cdhash* ]]; then
      echo "::error::Signed with the certificate, but the designated requirement is a cdhash: macOS would take every build for a new app."
      exit 1
    fi
    ;;
  delete)
    if [ -f "$keychain" ]; then
      security delete-keychain "$keychain"
    fi
    rm -rf "$RUNNER_TEMP"/signing.*
    ;;
  *)
    echo "usage: $0 import | check <app> | delete" >&2
    exit 2
    ;;
esac
