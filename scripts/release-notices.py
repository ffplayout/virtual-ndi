#!/usr/bin/env python3
"""Collect notices for the approved dependency graph of a locked release build."""

import json
from pathlib import Path
import re
import shutil
import subprocess
import sys


APPROVED = {
    "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "ISC", "MIT", "Unicode-3.0", "Zlib",
}


def output(*args):
    return subprocess.check_output(args, text=True)


def validate_license(package):
    expression = package.get("license") or ""
    terms = set(re.findall(r"[\w.-]+", expression)) - {"AND", "OR"}
    if not terms or not terms <= APPROVED:
        raise SystemExit(f"Review license for {package['name']}: {expression!r}")


def copy_notices(package, destination):
    root = Path(package["manifest_path"]).parent
    destination.mkdir()
    notices = {
        file for file in root.iterdir()
        if file.is_file() and re.match(r"^(LICENSE|LICENCE|COPYING|NOTICE)([._-]|$)", file.name, re.I)
    }
    if package.get("license_file"):
        notices.add(root / package["license_file"])
    if not notices:
        raise SystemExit(f"No license notice found for {package['name']}")
    for path in sorted(notices):
        shutil.copyfile(path, destination / path.name)

    if package["name"] == "grafton-ndi":
        lines = (root / "src/sys/bindings.rs").read_text().splitlines()
        start = next(i for i, line in enumerate(lines) if "Copyright" in line)
        end = next(i for i in range(start, len(lines)) if "THE SOFTWARE." in lines[i])
        (destination / "NDI-bindings-MIT.txt").write_text(
            "\n".join(line.removeprefix("//").lstrip() for line in lines[start:end + 1]) + "\n"
        )

    if package["name"] == "sdl3-src":
        if package["version"] != "3.4.22":
            raise SystemExit("Review SDL's bundled C sources before releasing a new SDL version")
        for relative, name in {
            "SDL/LICENSE.txt": "SDL.txt",
            "SDL/src/video/yuv2rgb/LICENSE": "SDL-yuv2rgb.txt",
        }.items():
            shutil.copyfile(root / relative, destination / name)
        embedded = {
            "src/events/imKStoUCS.c": "Permission is hereby granted",
            "src/filesystem/unix/SDL_sysfilesystem.c": "Copyright (c) 2007 Red Hat",
            "src/video/x11/edid-parse.c": "Permission is hereby granted",
            "src/video/x11/xsettings-client.c": "Permission to use, copy, modify",
            "src/video/stb_image.h": "ALTERNATIVE A - MIT License",
            "src/video/SDL_rotate.c": "Original copyright follows",
            "src/core/linux/SDL_evdev_capabilities.c": "2020 Collabora",
            "src/stdlib/SDL_qsort.c": "Gareth McCaughan",
            "src/render/SDL_render_debug_font.h": "public domain VGA fonts",
        }
        for relative, marker in embedded.items():
            text = (root / "SDL" / relative).read_text()
            start = text.index(marker)
            block_start = text.rfind("/*", 0, start)
            block_end = text.index("*/", start) + 2
            if block_start < 0:
                raise SystemExit(f"Could not locate SDL notice in {relative}")
            (destination / f"SDL-{Path(relative).name}.txt").write_text(
                text[block_start:block_end] + "\n"
            )
        libm = root / "SDL/src/libm"
        for source in sorted(libm.glob("*.c")):
            for block in re.findall(r"/\*.*?\*/", source.read_text(), re.S):
                if "Copyright" in block and "Permission" in block:
                    (destination / f"SDL-libm-{source.name}.txt").write_text(block + "\n")
                    break


def main(destination):
    target = next(line.split(": ", 1)[1] for line in output("rustc", "-vV").splitlines()
                  if line.startswith("host: "))
    metadata = json.loads(output("cargo", "metadata", "--locked", "--format-version", "1",
                                 "--filter-platform", target))
    current = metadata["resolve"]["root"]
    packages = {(p["name"], p["version"]): p for p in metadata["packages"] if p["id"] != current}
    tree = output("cargo", "tree", "--locked", "--target", target, "--edges", "normal,build",
                  "--prefix", "none", "--format", "{p}")
    selected = set()
    for line in tree.splitlines():
        name, version, *_ = line.split()
        key = name, version.removeprefix("v")
        if key in packages:
            selected.add(key)
        elif name != "virtual-ndi":
            raise SystemExit(f"Could not identify dependency from cargo tree: {line}")

    destination.mkdir(parents=True)
    index = []
    for key in sorted(selected):
        package = packages[key]
        validate_license(package)
        folder = "-".join(key)
        copy_notices(package, destination / folder)
        index.append(f"{folder}: {package['license']}")
    if target.endswith("-apple-darwin"):
        index.append(
            "Clang compiler-rt builtins: Apache-2.0 WITH LLVM-exception "
            "(see rust/licenses)\n"
            "https://github.com/llvm/llvm-project/tree/main/compiler-rt"
        )
    (destination / "DEPENDENCIES.txt").write_text("\n".join(index) + "\n")

    rust_docs = Path(output("rustc", "--print", "sysroot").strip()) / "share/doc/rust"
    rust_destination = destination / "rust"
    rust_destination.mkdir()
    shutil.copyfile(rust_docs / "COPYRIGHT-library.html", rust_destination / "COPYRIGHT-library.html")
    shutil.copytree(rust_docs / "licenses", rust_destination / "licenses")


if __name__ == "__main__":
    main(Path(sys.argv[1]))
