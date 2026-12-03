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

## NDI runtime

The Rust build uses pregenerated [grafton-ndi](https://github.com/GrantSparks/grafton-ndi)
bindings. Commands that use NDI load the NDI 6 runtime at startup.
Obtain the runtime separately from the
[official NDI distribution](https://ndi.video/for-developers/ndi-sdk/download/).

If the runtime is outside the standard library search paths, set
`NDI_RUNTIME_DIR_V6` to the directory containing `libndi.dylib` on macOS
or `libndi.so.6` on Linux. For a single invocation, pass `--runtime-dir`:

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

`send` generates 1080p25 UYVY color bars, a clock that shows elapsed time
since transmission began, and a 1 kHz stereo tone at 48 kHz. Omit
`--duration` to run until interrupted. `probe` accepts a unique short name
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
