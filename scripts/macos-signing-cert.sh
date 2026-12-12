#!/bin/bash
# Create (once) the self-signed code signing certificate macOS builds are signed with, trust it on
# this Mac for code signing, and optionally hand it to the Release workflow as repository secrets.
#
#   bash scripts/macos-signing-cert.sh                 create or reuse, import, trust
#   bash scripts/macos-signing-cert.sh --set-secrets   also set MACOS_SIGNING_CERTIFICATE[_PASSWORD]
#   bash scripts/macos-signing-cert.sh --status        show what exists, change nothing
#
# A stable certificate makes the app's designated requirement `identifier ... and certificate leaf`
# instead of an ad-hoc cdhash, so permissions macOS grants (removable volumes, files and folders)
# survive updates. Back up the .p12 and its password: a new certificate asks for every permission again.
set -euo pipefail

NAME="Minh Spark Code Signing"
DIR="$HOME/.tauri"
P12="$DIR/minhspark-codesign.p12"
PASSWORD_FILE="$DIR/minhspark-codesign.password"
REPO="${REPO:-buidangminh23/quota-control}"
OPENSSL=/usr/bin/openssl
LOGIN_KEYCHAIN="$HOME/Library/Keychains/login.keychain-db"

die() { echo "error: $*" >&2; exit 1; }
[ "$(uname -s)" = Darwin ] || die "run this on a Mac"

identity_hash() {
  security find-identity -v -p codesigning "$LOGIN_KEYCHAIN" 2>/dev/null | awk -v n="\"$NAME\"" 'index($0, n) {print $2; exit}'
}

status() {
  [ -f "$P12" ] && echo "certificate file: $P12" || echo "certificate file: missing"
  local hash; hash="$(identity_hash)"
  [ -n "$hash" ] && echo "trusted identity: $hash \"$NAME\"" || echo "trusted identity: missing"
  if command -v gh >/dev/null; then
    gh secret list -R "$REPO" 2>/dev/null | awk '/^MACOS_SIGNING_CERTIFICATE/{print "secret: " $1}' || true
  fi
}

create() {
  mkdir -p "$DIR"; chmod 700 "$DIR"
  [ -f "$P12" ] && return
  local work; work="$(mktemp -d)"; trap 'rm -rf "$work"' RETURN
  cat >"$work/cert.cnf" <<EOF
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no
[dn]
CN = $NAME
[ext]
basicConstraints = critical, CA:false
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
subjectKeyIdentifier = hash
EOF
  "$OPENSSL" req -x509 -newkey rsa:3072 -nodes -sha256 -days 7300 \
    -keyout "$work/key.pem" -out "$work/cert.pem" -config "$work/cert.cnf" 2>/dev/null
  umask 077
  "$OPENSSL" rand -hex 24 | tr -d '\n' >"$PASSWORD_FILE"
  "$OPENSSL" pkcs12 -export -inkey "$work/key.pem" -in "$work/cert.pem" -name "$NAME" \
    -out "$P12" -passout "file:$PASSWORD_FILE"
  chmod 600 "$P12" "$PASSWORD_FILE"
  echo "created $P12"
}

import_and_trust() {
  if [ -z "$(security find-certificate -c "$NAME" "$LOGIN_KEYCHAIN" 2>/dev/null)" ]; then
    security import "$P12" -k "$LOGIN_KEYCHAIN" -P "$(cat "$PASSWORD_FILE")" -T /usr/bin/codesign >/dev/null
    echo "imported into the login keychain"
  fi
  if [ -z "$(identity_hash)" ]; then
    local pem; pem="$(mktemp)"
    security find-certificate -c "$NAME" -p "$LOGIN_KEYCHAIN" >"$pem"
    echo "macOS will ask for your password to trust the certificate for code signing"
    security add-trusted-cert -r trustRoot -p codeSign -k "$LOGIN_KEYCHAIN" "$pem"
    rm -f "$pem"
  fi
  local hash; hash="$(identity_hash)"
  [ -n "$hash" ] || die "the certificate is not a valid code signing identity yet"
  echo "identity: $hash \"$NAME\""
}

set_secrets() {
  command -v gh >/dev/null || die "gh is not installed"
  base64 -i "$P12" | tr -d '\n' | gh secret set MACOS_SIGNING_CERTIFICATE -R "$REPO"
  gh secret set MACOS_SIGNING_CERTIFICATE_PASSWORD -R "$REPO" <"$PASSWORD_FILE"
  echo "set MACOS_SIGNING_CERTIFICATE and MACOS_SIGNING_CERTIFICATE_PASSWORD on $REPO"
}

case "${1:-}" in
  --status) status ;;
  "") create; import_and_trust ;;
  --set-secrets) create; import_and_trust; set_secrets ;;
  *) die "usage: $0 [--set-secrets|--status]" ;;
esac
