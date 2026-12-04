# virtual-ndi

A Rust command-line tool for discovering NDI sources, sending a test signal,
and playing or checking received streams on macOS and Linux.

## Build

The build requires Rust 1.88 or later. The default build includes the SDL3
player and links SDL3 statically. Install CMake and a native C compiler.
On Linux, also install the development packages
for the [SDL video and audio backends](https://wiki.libsdl.org/SDL3/README-linux)
you want to use.

```sh
cargo build --locked
```

For a command-line-only build with `list`, `send`, and `probe`:

```sh
cargo build --locked --no-default-features
```

## Release packages

The [release workflow](.github/workflows/release.yml) builds macOS `.pkg`,
Debian/Ubuntu `.deb`, and Fedora/Rocky Linux `.rpm` packages for x86-64
and ARM64. It builds the DEB on Ubuntu 22.04 and tests it on Ubuntu 22.04/24.04
and Debian 12/13. It builds the RPM on Rocky Linux 9 and tests it on Rocky
Linux 9/10 and Fedora 45.

Run the workflow manually to get test artifacts. Pushing a tag matching the
version in `Cargo.toml`, such as `v0.1.1`, publishes the packages and
`SHA256SUMS` to GitHub Releases after verification.

The macOS installers use `/usr/local/bin`. Linux packages
use `/usr/bin` and declare system dependencies through the package manager.
Their SDL player uses X11 (or XWayland on a Wayland desktop) and ALSA.
SDL3 is linked into the executable. Install the NDI runtime separately on
the target system. Each package includes the project license and third-party
notices, and the build stops if it encounters an unapproved dependency license.

Install the file for your platform and architecture:

```sh
# macOS
sudo installer -pkg './virtual-ndi-<version>-macos-<arch>.pkg' -target /

# Debian or Ubuntu
sudo apt install './virtual-ndi_<version>_<arch>.deb'

# Fedora or Rocky Linux
sudo dnf install './virtual-ndi-<version>-1.el9.<arch>.rpm'
```

## NDI runtime

The Rust build uses pregenerated [grafton-ndi](https://github.com/GrantSparks/grafton-ndi)
bindings. Commands that use NDI load the NDI 6 runtime at startup.
Obtain the runtime separately from the
[official NDI distribution](https://ndi.video/for-developers/ndi-sdk/download/).

On macOS, the program looks for `libndi.dylib` beside the executable. It also
searches `/usr/local/lib`, so a runtime installed at
`/usr/local/lib/libndi.dylib` is available without configuration.

For a custom location, set `NDI_RUNTIME_DIR_V6` to the absolute directory
containing `libndi.dylib` on macOS or `libndi.so.6` on Linux. The configured
directory is searched after the executable directory and before the platform
library search paths. To select a directory explicitly for one invocation,
pass `--runtime-dir`:

```sh
./target/debug/virtual-ndi --runtime-dir /path/to/ndi-runtime list
```

On Linux, use the runtime for the machine's architecture. It requires glibc
and the Avahi client libraries. Run the Avahi daemon for mDNS discovery.

## CLI

```sh
./target/debug/virtual-ndi list --timeout 5
./target/debug/virtual-ndi send --name TestSignal --duration 30
```

In a second terminal, check the test signal:

```sh
./target/debug/virtual-ndi probe --source TestSignal --duration 5 --expect-test-signal
```

`send` generates 1080p UYVY color bars (25 fps by default), a clock that shows elapsed time
since transmission began, and a 1 kHz stereo tone at 48 kHz. Choose the frame
rate with `--fps`, using an integer or an exact fraction between 1 and 240 fps:

```sh
./target/debug/virtual-ndi send --name TestSignal --fps 30000/1001
./target/debug/virtual-ndi send --name TestSignal --fps 59.94 --duration 30
./target/debug/virtual-ndi probe --source TestSignal --expect-fps 30000/1001
```

Broadcast aliases `23.976`, `29.97`, `59.94`, and `119.88` select `24000/1001`,
`30000/1001`, `60000/1001`, and `120000/1001` respectively. `30` means exactly
30 fps. Frame deadlines and timecodes use the exact fraction; audio uses absolute
48 kHz sample positions. At 29.97 fps, packets alternate between 1601 and 1602
samples per channel, preserving the tone phase without cumulative rounding drift.
If the sender is overloaded, missed slots are skipped rather than sent in a burst.
These rates do not imply drop-frame timecode numbering.

`--expect-test-signal` accepts any test-signal frame rate. `--expect-fps` additionally
requires the specified rate and enables test-signal format/timestamp checks.
`receive` uses FrameSync to adapt source video to its display loop and audio to
the output device; it can receive the fractional rates without a separate fps option.
The display loop currently runs at up to 60 Hz, so higher source rates may skip frames.

Omit `--duration` to run until interrupted. `probe` accepts a unique short name
or the full source name shown by `list`. Use `--expect-test-signal` to
validate the test signal's formats and timestamps. For other NDI sources,
use `probe --source NAME`. An interrupted probe exits with status 130.

To watch and listen to a source, run:

```sh
./target/debug/virtual-ndi receive --source TestSignal
```

`receive` opens a resizable SDL3 window and plays stereo audio through the
default output device. It uses NDI FrameSync for playback and resumes when
the selected source returns after a signal interruption. Press Escape or
close the window to stop. Use `--mute` for video-only playback.

## Tests

Run `cargo test --locked` for tests that require no NDI runtime. With an NDI
runtime and working discovery, run `cargo test --locked --test cli -- --ignored`
to test sending, probing, and playback in separate processes. The playback
test uses SDL's dummy drivers to test with no display or speakers.

## License

The project code is licensed under the [MIT License](LICENSE). The NDI SDK
and runtime are subject to the vendor terms included in the SDK. SDL3 is
distributed under the [zlib license](https://www.libsdl.org/license.php).
