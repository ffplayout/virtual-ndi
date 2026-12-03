#!/usr/bin/env python3
"""Build a native package from the release binary and its license notices."""

import argparse
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tempfile

NOTICE_SCRIPT = Path(__file__).with_name("release-notices.py")
MACOS_PACKAGE_SCRIPT = Path(__file__).with_name("package-macos.sh")
MACOS_MIN_VERSION = "11.0"
MACOS_SIGNING_VARIABLES = (
    "REQUIRE_SIGNED",
    "APPLE_CERTIFICATE",
    "APPLE_CERTIFICATE_PASSWORD",
    "APPLE_SIGNING_IDENTITY",
    "APPLE_INSTALLER_CERTIFICATE",
    "APPLE_INSTALLER_CERTIFICATE_PASSWORD",
    "APPLE_API_KEY_ID",
    "APPLE_API_PRIVATE_KEY",
    "APPLE_ISSUER_ID",
)

NAME = "virtual-ndi"
SUMMARY = "NDI discovery, test signals, and SDL3 playback"
PACKAGE_LICENSE = (
    "MIT AND Apache-2.0 AND (Apache-2.0 WITH LLVM-exception) "
    "AND BSD-2-Clause AND BSD-3-Clause AND HPND-sell-variant AND ISC AND Unicode-3.0 AND Zlib"
)
DEB_RUNTIME = (
    "libavahi-client3, libasound2t64 | libasound2, libx11-6, libxext6, libxrandr2, "
    "libxcursor1, libxi6, libxfixes3, libxss1, libxtst6"
)
RPM_RUNTIME = (
    "avahi-libs, alsa-lib, libX11, libXext, libXrandr, libXcursor, "
    "libXi, libXfixes, libXtst"
)


def run(*args, **kwargs):
    subprocess.run(args, check=True, **kwargs)


def output(*args, **kwargs):
    return subprocess.check_output(args, text=True, **kwargs)


def check_binary(binary, format):
    if format == "pkg":
        links = [line.split()[0] for line in output("otool", "-L", binary).splitlines()
                 if line.startswith("\t")]
        bad = [link for link in links if not link.startswith(("/usr/lib/", "/System/Library/"))]
    else:
        dynamic = output("readelf", "-d", binary)
        links = re.findall(r"\(NEEDED\).*?\[([^]]+)\]", dynamic)
        allowed = re.compile(r"(lib(c|m|dl|rt|pthread|gcc_s)\.so\.\d+|ld-linux[-\w]*\.so\.\d+)")
        bad = [link for link in links if not allowed.fullmatch(link)]
        if "RPATH" in dynamic or "RUNPATH" in dynamic:
            raise SystemExit("Unexpected search path in Linux release binary")
    if not links or bad:
        raise SystemExit(f"Unexpected dynamic libraries in {binary}: {bad or links}")
    run(binary, "receive", "--help", stdout=subprocess.DEVNULL)


def stage(root, prefix, binary):
    executable = root / prefix / "bin" / NAME
    executable.parent.mkdir(parents=True)
    shutil.copyfile(binary, executable)
    executable.chmod(0o755)
    docs = root / prefix / "share" / "doc" / NAME
    run(sys.executable, NOTICE_SCRIPT, docs / "third-party")
    shutil.copyfile("README.md", docs / "README.md")
    shutil.copyfile("LICENSE", docs / "LICENSE")
    for path in docs.rglob("*"):
        if path.is_file():
            contents = path.read_bytes()
            if b"\0" in contents:
                raise SystemExit(f"Unexpected binary in documentation payload: {path.name}")
            contents.decode("utf-8")
    return executable


def build_deb(root, out, work, binary, version, arch):
    executable = stage(root, Path("usr"), binary)
    # Derive minimum library versions from the ELF symbols on the build system.
    debian = work / "debian"
    debian.mkdir(exist_ok=True)
    (debian / "control").write_text(
        f"Source: {NAME}\n\nPackage: {NAME}\nArchitecture: any\nDescription: {SUMMARY}\n"
    )
    dependencies = output("dpkg-shlibdeps", "-O", f"-e{executable}", cwd=work).strip()
    if not dependencies.startswith("shlibs:Depends="):
        raise SystemExit(f"Unexpected dpkg-shlibdeps output: {dependencies}")
    control = root / "DEBIAN"
    control.mkdir()
    (control / "control").write_text(
        f"Package: {NAME}\nVersion: {version}\nArchitecture: {arch}\n"
        f"Maintainer: ffplayout <2212056+jb-alvarado@users.noreply.github.com>\n"
        f"Section: video\nPriority: optional\n"
        f"Depends: {dependencies.split('=', 1)[1]}, {DEB_RUNTIME}\n"
        f"Recommends: avahi-daemon\nDescription: {SUMMARY}\n"
    )
    docs = root / "usr/share/doc" / NAME
    (docs / "copyright").write_text(
        (docs / "LICENSE").read_text()
        + "\nDependency license notices are provided in the third-party subdirectory.\n"
    )
    run("dpkg-deb", "--root-owner-group", "--build", root, out / f"{NAME}_{version}_{arch}.deb")


def build_rpm(root, out, work, binary, version, arch):
    stage(root, Path("usr"), binary)
    docs = f"/usr/share/doc/{NAME}"
    specfile = work / "package.spec"
    specfile.write_text(
        f"%global debug_package %{{nil}}\n"
        f"Name: {NAME}\nVersion: {version}\nRelease: 1%{{?dist}}\nSummary: {SUMMARY}\n"
        f"License: {PACKAGE_LICENSE}\nURL: https://github.com/ffplayout/{NAME}\n"
        f"BuildArch: {arch}\nRequires: {RPM_RUNTIME}\nRecommends: avahi, libXScrnSaver\n"
        f"\n%description\n{SUMMARY}\n"
        f'\n%install\nmkdir -p "%{{buildroot}}"\ncp -a "{root}/." "%{{buildroot}}/"\n'
        f"\n%files\n/usr/bin/{NAME}\n%dir {docs}\n"
        f"%doc {docs}/README.md\n%license {docs}/LICENSE\n%license {docs}/third-party\n"
    )
    run("rpmbuild", "-bb", "--define", f"_topdir {work}", "--define", f"_rpmdir {out}",
        "--define", "_build_id_links none", specfile)
    for artifact in (out / arch).glob("*.rpm"):
        artifact.rename(out / artifact.name)
    (out / arch).rmdir()


def build_pkg(root, out, work, binary, version, arch, signing_env):
    executable = stage(root, Path("usr/local"), binary)
    with tempfile.TemporaryDirectory(prefix=".macos-", dir=out) as temp:
        package = Path(temp) / f"{NAME}-{version}-macos-{arch}.pkg"
        run("bash", MACOS_PACKAGE_SCRIPT, root, executable, version, package, env=signing_env)
        expanded = work / "expanded"
        run("pkgutil", "--expand-full", package, expanded)
        payload = expanded / "Payload"
        expected = {p.relative_to(root) for p in root.rglob("*") if p.is_file()}
        actual = {p.relative_to(payload) for p in payload.rglob("*") if p.is_file()}
        if expected != actual:
            raise SystemExit(f"Unexpected macOS payload: {expected ^ actual}")
        installed = payload / executable.relative_to(root)
        run("codesign", "--verify", "--strict", installed)
        run(installed, "receive", "--help", stdout=subprocess.DEVNULL)
        package.chmod(0o644)
        package.replace(out / package.name)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("format", choices=("deb", "rpm", "pkg"))
    parser.add_argument("--out", type=Path, default=Path("dist"))
    args = parser.parse_args()
    system = platform.system()
    if system != ("Darwin" if args.format == "pkg" else "Linux"):
        parser.error("build the package on its native OS")
    if args.format == "pkg":
        # Build scripts and dependency tooling should never inherit signing credentials.
        signing_variables = {
            key: os.environ.pop(key) for key in MACOS_SIGNING_VARIABLES if key in os.environ
        }
        signing_env = {**os.environ, **signing_variables}
        run("bash", MACOS_PACKAGE_SCRIPT, "--check", env=signing_env)
    manifest = json.loads(output("cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"))
    package = next(p for p in manifest["packages"] if p["name"] == NAME)
    version = package["version"]
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
        parser.error("native packages require a stable Cargo version (MAJOR.MINOR.PATCH)")
    tag = os.environ.get("RELEASE_TAG")
    if tag and tag != f"v{version}":
        parser.error(f"tag {tag} must match Cargo version v{version}")
    arch = {
        "deb": {"x86_64": "amd64", "aarch64": "arm64"},
        "rpm": {"x86_64": "x86_64", "aarch64": "aarch64"},
        "pkg": {"x86_64": "x86_64", "arm64": "arm64"},
    }[args.format].get(platform.machine())
    if arch is None:
        parser.error(f"unsupported architecture: {platform.machine()}")
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="virtual-ndi-package-") as temp:
        work = Path(temp)
        host = next(line.removeprefix("host: ") for line in output("rustc", "-vV").splitlines()
                    if line.startswith("host: "))
        target_dir = work / "target"
        build_env = os.environ.copy()
        if args.format == "pkg":
            # Use the same deployment target for rustc and SDL's CMake build.
            build_env["MACOSX_DEPLOYMENT_TARGET"] = (
                build_env.get("MACOSX_DEPLOYMENT_TARGET") or MACOS_MIN_VERSION
            )
        run("cargo", "build", "--release", "--locked", "--bin", NAME,
            "--target", host, "--target-dir", target_dir, env=build_env)
        binary = target_dir / host / "release" / NAME
        check_binary(binary, args.format)
        if output(binary, "--version").strip() != f"{NAME} {version}":
            raise SystemExit(f"Release binary does not match package version {version}")
        if args.format == "pkg":
            build_pkg(work / "payload", out, work, binary, version, arch, signing_env)
        elif args.format == "deb":
            build_deb(work / "debian" / NAME, out, work, binary, version, arch)
        else:
            build_rpm(work / "payload", out, work, binary, version, arch)


if __name__ == "__main__":
    main()
