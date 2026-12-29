#!/usr/bin/env bash
# Make the certificate that signs all macOS builds of Halyard. Run it ONCE, in a terminal:
#
#   scripts/make-signing-cert.sh
#
# macOS remembers Accessibility and Screen Recording permissions by an app's signature. Signed
# ad-hoc, every build is a new app; signed with this one certificate, they are all the same.
#
# It creates a self-signed code signing certificate "Halyard Self-Signed" (10 years), puts it in
# the login keychain, offers to save a backup and to set the two repository secrets the GitHub
# builds sign with. It adds no trust settings; codesign does not need any.
#
#   --keychain <file>   use this keychain instead of the login keychain (for testing)
set -euo pipefail
umask 077

name="Halyard Self-Signed"
# The openssl of macOS (LibreSSL): `security import` reads its .p12 files. A Homebrew OpenSSL 3
# or newer writes files it may not read.
openssl=/usr/bin/openssl

fail() {
  echo "error: $*" >&2
  exit 1
}

keychain=""
while [ $# -gt 0 ]; do
  case "$1" in
    --keychain)
      [ $# -ge 2 ] || fail "--keychain needs a file"
      keychain="$2"
      shift 2
      ;;
    *)
      echo "unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

[ "$(uname -s)" = Darwin ] || fail "this is for macOS"
if [ -z "$keychain" ]; then
  keychain=$(security login-keychain | sed 's/^[[:space:]]*"//; s/"[[:space:]]*$//')
fi
[[ "$keychain" = /* ]] || fail "the keychain must be an absolute path: $keychain"
[ -f "$keychain" ] || fail "no such keychain: $keychain"

cd "$(dirname "$0")/.."
# The same for every worktree of this repository.
git_dir() { (cd "$1" && cd "$(git rev-parse --git-common-dir 2>/dev/null)" 2>/dev/null && pwd -P) || true; }
own_git_dir=$(git_dir .)
own_root=$(pwd -P)

# A second certificate would take the permissions away again, so never make one.
for where in "$keychain" ""; do
  if security find-certificate -c "$name" ${where:+"$where"} >/dev/null 2>&1; then
    fail "a \"$name\" certificate exists already; keep using it (Keychain Access shows it).
Only if it is lost or expired: delete it there, with its private key, and run this again.
(Backup and GitHub secrets for an existing one: docs/packaging.md, Signing.)"
  fi
done

repo=""
if command -v gh >/dev/null; then
  repo=$(gh repo view --json nameWithOwner --jq .nameWithOwner 2>/dev/null) || repo=""
fi
if [ -n "$repo" ]; then
  secrets=$(gh secret list -R "$repo" 2>/dev/null) || secrets=""
  if grep -q '^MACOS_CERT_P12[[:space:]]' <<<"$secrets"; then
    fail "$repo has the secret MACOS_CERT_P12 already: there is a certificate, probably on another
Mac. Import its backup instead (docs/packaging.md, Signing). Only if it is lost: run
  gh secret delete MACOS_CERT_P12 -R $repo
  gh secret delete MACOS_CERT_PASSWORD -R $repo
and then this script again."
  fi
fi

tmp=$(mktemp -d "${TMPDIR:-/tmp}/halyard-cert.XXXXXX")
trap 'rm -rf "$tmp"' EXIT

cat >"$tmp/cert.cnf" <<CNF
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no
[dn]
CN = $name
[ext]
basicConstraints = critical, CA:false
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
subjectKeyIdentifier = hash
CNF

echo "Creating the certificate …"
"$openssl" req -x509 -newkey rsa:3072 -nodes -sha256 -days 3650 -config "$tmp/cert.cnf" \
  -keyout "$tmp/key.pem" -out "$tmp/cert.pem" 2>"$tmp/openssl.log" ||
  fail "openssl: $(cat "$tmp/openssl.log")"

# make_p12 <passphrase file> <output>
make_p12() {
  "$openssl" pkcs12 -export -name "$name" -inkey "$tmp/key.pem" -in "$tmp/cert.pem" \
    -passout "file:$1" -out "$2"
}

# The password for GitHub. printf is built into the shell, so it does not show in `ps`.
password=$("$openssl" rand -hex 32)
printf '%s' "$password" >"$tmp/password"
make_p12 "$tmp/password" "$tmp/cert.p12"

# `security -i` reads the command from stdin, so the password is no argument of a process.
quote() {
  local s=${1//\\/\\\\}
  printf '"%s"' "${s//\"/\\\"}"
}
echo "Importing it into $keychain …"
echo "import $(quote "$tmp/cert.p12") -k $(quote "$keychain") -f pkcs12 -P $(quote "$password") -T /usr/bin/codesign" |
  security -i >/dev/null || fail "the import into the keychain failed"
unset password

fingerprint=$("$openssl" x509 -in "$tmp/cert.pem" -noout -fingerprint -sha1 | sed 's/.*=//; s/://g')
security find-identity -p codesigning "$keychain" | grep -q "$fingerprint" ||
  fail "the keychain does not list the new identity"
echo "Done: \"$name\", $fingerprint"

# Keep asking until a backup is written or skipped. Sets $backup.
backup=""
save_backup() {
  local path dir first second
  echo
  echo "Keep a backup. With the certificate lost, a new one is needed, and every installed"
  echo "Halyard has to be given its permissions again."
  while true; do
    printf 'Save it as (a file outside the repository, e.g. ~/halyard-signing.p12; Enter skips): '
    IFS= read -r path || path=""
    echo
    [ -n "$path" ] || return 0
    case "$path" in "~/"*) path="$HOME/${path#"~/"}" ;; esac
    [[ "$path" = /* ]] || { echo "Please give a full path."; continue; }
    [ ! -e "$path" ] || { echo "$path exists already."; continue; }
    dir=$(dirname "$path")
    [ -d "$dir" ] || { echo "There is no folder $dir."; continue; }
    dir=$(cd "$dir" && pwd -P)
    if [[ "$dir/" = "$own_root/"* ]] || { [ -n "$own_git_dir" ] && [ "$(git_dir "$dir")" = "$own_git_dir" ]; }; then
      echo "That is inside the repository."
      continue
    fi
    printf 'Passphrase for the backup (8 characters or more, not shown): '
    IFS= read -rs first || return 0
    echo
    printf 'Again: '
    IFS= read -rs second || return 0
    echo
    [ "$first" = "$second" ] || { echo "They differ."; continue; }
    [ ${#first} -ge 8 ] || { echo "Too short."; continue; }
    # Other characters may be encoded differently by the programs that read the file.
    if LC_ALL=C grep -q '[^ -~]' <<<"$first"; then
      echo "Only plain ASCII characters, please."
      continue
    fi
    printf '%s' "$first" >"$tmp/passphrase"
    if make_p12 "$tmp/passphrase" "$dir/$(basename "$path")"; then
      backup="$dir/$(basename "$path")"
      echo "Saved $backup. Keep the file and the passphrase somewhere safe (a password manager)."
      return 0
    fi
    echo "Could not write it."
  done
}
save_backup

by_hand() {
  echo
  echo "To set the GitHub secrets by hand:"
  if [ -z "$backup" ]; then
    echo "  0. In Keychain Access, login → My Certificates, export \"$name\" as a .p12 file"
    echo "     with a passphrase."
  fi
  echo "  1. base64 -i ${backup:-<file.p12>} | gh secret set MACOS_CERT_P12"
  echo "  2. gh secret set MACOS_CERT_PASSWORD      (it asks: type the file's passphrase)"
  echo "Or in the browser (Settings → Secrets and variables → Actions), the first value copied"
  echo "with: base64 -i ${backup:-<file.p12>} | pbcopy"
}

echo
if [ -z "$repo" ]; then
  echo "The GitHub CLI (gh) is not there, not signed in, or finds no repository here."
  by_hand
else
  echo "The GitHub builds need the certificate as the secrets MACOS_CERT_P12 and MACOS_CERT_PASSWORD."
  printf 'Set both now in %s? Type "yes": ' "$repo"
  IFS= read -r answer || answer=""
  echo
  if [ "$answer" = yes ]; then
    # gh reads each value from stdin.
    if base64 -i "$tmp/cert.p12" | gh secret set MACOS_CERT_P12 -R "$repo" &&
      gh secret set MACOS_CERT_PASSWORD -R "$repo" <"$tmp/password"; then
      echo "Both secrets are set."
    else
      echo "Setting the secrets failed." >&2
      by_hand
    fi
  else
    by_hand
  fi
fi

cat <<NEXT

Next:
  1. Build as usual (scripts/package-macos.sh). The first time macOS may ask whether codesign
     may use the key: choose "Always Allow".
  2. Once, after installing the first build signed this way: System Settings → Privacy &
     Security → Accessibility, remove Halyard with "-" and add it again; the same under Screen
     Recording. Then restart Halyard.
NEXT
