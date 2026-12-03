#!/usr/bin/env bash
set -euo pipefail

format=${1:?expected deb or rpm}
case "$format" in
    deb)
        # Minimal container images may exclude /usr/share/doc during installation.
        contents=$(dpkg-deb --fsys-tarfile /packages/*.deb | tar -tf -)
        for notice in LICENSE third-party/DEPENDENCIES.txt third-party/rust/COPYRIGHT-library.html; do
            grep -Fx "./usr/share/doc/virtual-ndi/$notice" <<< "$contents"
        done
        export DEBIAN_FRONTEND=noninteractive
        apt-get update
        apt-get install -y --no-install-recommends /packages/*.deb
        payload=$(dpkg-query -L virtual-ndi)
        ;;
    rpm)
        dnf install -y /packages/*.rpm
        payload=$(rpm -ql virtual-ndi)
        test -f /usr/share/doc/virtual-ndi/LICENSE
        test -f /usr/share/doc/virtual-ndi/third-party/DEPENDENCIES.txt
        test -f /usr/share/doc/virtual-ndi/third-party/rust/COPYRIGHT-library.html
        ;;
    *) echo "Unsupported package format: $format" >&2; exit 2 ;;
esac

while IFS= read -r entry; do
    case "$entry" in
        /|/.|/usr|/usr/bin|/usr/bin/virtual-ndi|/usr/share|/usr/share/doc|/usr/share/doc/virtual-ndi|/usr/share/doc/virtual-ndi/*) ;;
        *) echo "Unexpected package payload: $entry" >&2; exit 1 ;;
    esac
done <<< "$payload"
virtual-ndi --version
virtual-ndi receive --help
if output=$(virtual-ndi --runtime-dir /nonexistent-ndi-runtime list 2>&1); then
    echo "Expected explicit missing runtime to fail" >&2
    exit 1
fi
grep -F 'cannot find NDI 6 runtime' <<< "$output"

case "$format" in
    deb) dpkg -r virtual-ndi ;;
    rpm) rpm -e virtual-ndi ;;
esac
test ! -e /usr/bin/virtual-ndi
test ! -e /usr/share/doc/virtual-ndi/third-party
