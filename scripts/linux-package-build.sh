#!/usr/bin/env bash
set -euo pipefail

format=${1:?expected deb or rpm}
case "$format" in
    deb)
        apt-get update
        apt-get install -y --no-install-recommends \
            build-essential cmake pkg-config binutils dpkg-dev python3 curl ca-certificates \
            libasound2-dev libx11-dev libxext-dev libxrandr-dev libxcursor-dev \
            libxi-dev libxfixes-dev libxss-dev libxtst-dev
        ;;
    rpm)
        dnf install -y \
            gcc gcc-c++ make cmake pkgconf-pkg-config binutils rpm-build python3 curl-minimal ca-certificates \
            alsa-lib-devel libX11-devel libXext-devel libXrandr-devel libXcursor-devel \
            libXi-devel libXfixes-devel libXScrnSaver-devel libXtst-devel
        ;;
    *) echo "Unsupported package format: $format" >&2; exit 2 ;;
esac

curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs -o /tmp/install-rust.sh
sh /tmp/install-rust.sh -y --profile minimal --default-toolchain stable --component rust-docs
export PATH="$HOME/.cargo/bin:$PATH"

mkdir -p /work
# Only copy files needed to build, test and package the application.
tar -C /src -cf - Cargo.toml Cargo.lock LICENSE README.md src scripts tests | tar -C /work -xf -
cd /work
cargo test --locked
python3 scripts/package.py "$format" --out /out
