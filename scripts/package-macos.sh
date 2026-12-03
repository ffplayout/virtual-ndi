#!/usr/bin/env bash
# Build the staged macOS payload and optionally sign and notarize the installer.
#
# APPLE_CERTIFICATE is a Base64 PKCS#12 holding the Developer ID Application
# identity. Set APPLE_CERTIFICATE_PASSWORD and APPLE_SIGNING_IDENTITY (name or
# SHA-1 fingerprint). Include the Developer ID Installer identity in the same
# PKCS#12 or provide APPLE_INSTALLER_CERTIFICATE as a separate Base64 PKCS#12.
# APPLE_INSTALLER_CERTIFICATE_PASSWORD defaults to APPLE_CERTIFICATE_PASSWORD.
# Notarization uses APPLE_API_KEY_ID, APPLE_API_PRIVATE_KEY (PEM or Base64)
# and APPLE_ISSUER_ID (the GitHub Actions variable).
# REQUIRE_SIGNED=1 requires both signing and notarization to succeed.

# Never trace certificate passwords or private keys.
set +x
set -euo pipefail

can_sign=false
if [[ -n ${APPLE_CERTIFICATE:-} && -n ${APPLE_CERTIFICATE_PASSWORD:-} &&
      -n ${APPLE_SIGNING_IDENTITY:-} ]]; then
    can_sign=true
fi

can_notarize=false
if [[ -n ${APPLE_API_KEY_ID:-} && -n ${APPLE_API_PRIVATE_KEY:-} &&
      -n ${APPLE_ISSUER_ID:-} ]]; then
    can_notarize=true
fi

if [[ ${REQUIRE_SIGNED:-} == 1 ]]; then
    if [[ $can_sign != true ]]; then
        echo "Apple Developer ID signing credentials are required." >&2
        exit 1
    fi
    if [[ $can_notarize != true ]]; then
        echo "Apple notarization credentials are required." >&2
        exit 1
    fi
fi

if [[ ${1:-} == --check ]]; then
    exit 0
fi

root=${1:?staged payload root required}
executable=${2:?staged executable required}
version=${3:?package version required}
package=${4:?output package path required}

umask 077
work=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/virtual-ndi-signing.XXXXXX")
keychain="$work/signing.keychain-db"
keychain_created=false
original_keychains=()

cleanup() {
    local status=$?
    trap - EXIT
    if [[ $keychain_created == true ]]; then
        security list-keychains -d user -s ${original_keychains[@]+"${original_keychains[@]}"} || status=1
        security delete-keychain "$keychain" || status=1
    fi
    rm -rf "$work" || status=1
    exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

import_certificate() {
    local data=$1 password=$2 file="$work/certificate.p12"
    printf '%s' "$data" | base64 --decode > "$file"
    security import "$file" -k "$keychain" -P "$password" -f pkcs12 \
        -T /usr/bin/codesign -T /usr/bin/productsign -T /usr/bin/security >/dev/null
    rm -f "$file"
}

xattr -cr "$root"
installer_identity=''
if [[ $can_sign == true ]]; then
    keychain_password=$(openssl rand -hex 32)
    if [[ ${GITHUB_ACTIONS:-} == true ]]; then
        printf '::add-mask::%s\n' "$keychain_password"
    fi
    keychains=$(security list-keychains -d user)
    while IFS= read -r existing; do
        [[ -z $existing ]] || original_keychains+=("$existing")
    done < <(printf '%s\n' "$keychains" | sed -E 's/^[[:space:]]*"//; s/"[[:space:]]*$//')

    security create-keychain -p "$keychain_password" "$keychain"
    keychain_created=true
    security set-keychain-settings -lut 21600 "$keychain"
    security unlock-keychain -p "$keychain_password" "$keychain"
    security list-keychains -d user -s "$keychain" ${original_keychains[@]+"${original_keychains[@]}"}
    import_certificate "$APPLE_CERTIFICATE" "$APPLE_CERTIFICATE_PASSWORD"
    if [[ -n ${APPLE_INSTALLER_CERTIFICATE:-} ]]; then
        import_certificate "$APPLE_INSTALLER_CERTIFICATE" \
            "${APPLE_INSTALLER_CERTIFICATE_PASSWORD:-$APPLE_CERTIFICATE_PASSWORD}"
    fi
    security set-key-partition-list -S apple-tool:,apple:,codesign: \
        -s -k "$keychain_password" "$keychain" >/dev/null

    installer_identity=$(security find-identity -v "$keychain" \
        | sed -nE 's/^[[:space:]]*[0-9]+\)[[:space:]]+[[:xdigit:]]{40}[[:space:]]+"(Developer ID Installer:[^"]+)".*/\1/p')
    if [[ -z $installer_identity || $installer_identity == *$'\n'* ]]; then
        echo "Expected exactly one valid Developer ID Installer identity." >&2
        exit 1
    fi
    entitlements="$(dirname "${BASH_SOURCE[0]}")/macos-entitlements.plist"
    codesign --force --options runtime --timestamp --keychain "$keychain" \
        --identifier org.ffplayout.virtual-ndi --entitlements "$entitlements" \
        --sign "$APPLE_SIGNING_IDENTITY" "$executable"
    codesign --verify --strict \
        -R '=anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] exists' \
        "$executable"
else
    codesign --force --identifier org.ffplayout.virtual-ndi --sign - "$executable"
    codesign --verify --strict "$executable"
fi

unsigned="$work/unsigned.pkg"
pkgbuild --root "$root" --identifier org.ffplayout.virtual-ndi \
    --version "$version" --install-location / "$unsigned"
if [[ -z $installer_identity ]]; then
    mv "$unsigned" "$package"
    echo "Created unsigned development installer."
    exit 0
fi

productsign --keychain "$keychain" --timestamp --sign "$installer_identity" "$unsigned" "$package"
pkgutil --check-signature "$package"
if [[ $can_notarize != true ]]; then
    echo "Created signed installer without notarization."
    exit 0
fi

key="$work/AuthKey.p8"
case "$APPLE_API_PRIVATE_KEY" in
    *'-----BEGIN PRIVATE KEY-----'*) printf '%s\n' "$APPLE_API_PRIVATE_KEY" > "$key" ;;
    *) printf '%s' "$APPLE_API_PRIVATE_KEY" | base64 --decode > "$key" ;;
esac
auth=(--key "$key" --key-id "$APPLE_API_KEY_ID" --issuer "$APPLE_ISSUER_ID")
report="$work/submission.json"
submit_status=0
xcrun notarytool submit "$package" "${auth[@]}" --wait --output-format json > "$report" || submit_status=$?
submission=$(plutil -extract id raw -o - "$report" 2>/dev/null || true)
status=$(plutil -extract status raw -o - "$report" 2>/dev/null || true)
if [[ $submit_status != 0 || $status != Accepted ]]; then
    echo "Notarization failed (${status:-no status}, submission ${submission:-unavailable})." >&2
    if [[ -n $submission ]]; then xcrun notarytool log "$submission" "${auth[@]}" || true; fi
    exit 1
fi
xcrun stapler staple "$package"
xcrun stapler validate "$package"
spctl --assess --type install --verbose "$package"
