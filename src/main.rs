#[cfg(feature = "player")]
mod player;
mod rate;
mod signal;
use rate::Rate;

use clap::{Parser, Subcommand, builder::NonEmptyStringValueParser};
use grafton_ndi::{
    Finder, FinderOptions, Ndi, Receiver, ReceiverColorFormat, ReceiverItemRef, ReceiverMode,
    ReceiverOptions, RuntimeOptions, Source,
};
use std::{
    error::Error,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const POLL: Duration = Duration::from_millis(100);
const MAX_MEDIA_GAP: Duration = Duration::from_secs(1);
const RECONNECT_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Debug)]
struct ProbeInterrupted;

impl std::fmt::Display for ProbeInterrupted {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("probe interrupted")
    }
}

impl Error for ProbeInterrupted {}

fn check_probe_interrupt(stopping: &AtomicBool) -> Result<()> {
    if stopping.load(Ordering::Relaxed) {
        return Err(ProbeInterrupted.into());
    }
    Ok(())
}

#[derive(Parser)]
#[command(version, about = "Discover, send and probe NDI sources")]
struct Cli {
    /// Directory containing the NDI 6 shared library.
    #[arg(long, global = true)]
    runtime_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List NDI sources seen during the discovery window.
    List {
        /// Discovery window in seconds.
        #[arg(long, default_value_t = 5, value_parser = positive_seconds())]
        timeout: u64,
    },
    /// Publish 1080p color bars, a running clock and a 1 kHz stereo tone.
    Send {
        #[arg(long, default_value = "virtual-ndi", value_parser = NonEmptyStringValueParser::new())]
        name: String,
        /// Rational frame rate, or broadcast alias such as 29.97 (30000/1001).
        #[arg(long, default_value = "25")]
        fps: Rate,
        /// Run for this many seconds. Omit to run until interrupted.
        #[arg(long, value_parser = positive_seconds())]
        duration: Option<u64>,
    },
    /// Monitor video and audio from one source.
    Probe {
        /// Full NDI source name or a unique short name.
        #[arg(long, value_parser = NonEmptyStringValueParser::new())]
        source: String,
        /// Capture window in seconds, after discovery.
        #[arg(long, default_value_t = 5, value_parser = positive_seconds())]
        duration: u64,
        /// Discovery window in seconds.
        #[arg(long, default_value_t = 5, value_parser = positive_seconds())]
        timeout: u64,
        /// Check the expected formats and timestamps of the virtual-ndi test signal.
        #[arg(long)]
        expect_test_signal: bool,
        /// Require this video rate (also enables test-signal format checks).
        #[arg(long)]
        expect_fps: Option<Rate>,
    },
    /// Play an NDI source in a window with SDL3.
    #[cfg(feature = "player")]
    Receive {
        /// Full NDI source name or a unique short name.
        #[arg(long, value_parser = NonEmptyStringValueParser::new())]
        source: String,
        /// Discovery window in seconds.
        #[arg(long, default_value_t = 5, value_parser = positive_seconds())]
        timeout: u64,
        /// Play video without opening an audio device.
        #[arg(long)]
        mute: bool,
    },
}

fn positive_seconds() -> clap::builder::RangedU64ValueParser<u64> {
    clap::value_parser!(u64).range(1..)
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("virtual-ndi: {error}");
            if error.is::<ProbeInterrupted>() {
                ExitCode::from(130)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}

fn run(cli: Cli) -> Result<()> {
    let ndi = open_runtime(cli.runtime_dir.as_deref())?;
    let stopping = Arc::new(AtomicBool::new(false));
    for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        signal_hook::flag::register(signal, Arc::clone(&stopping))?;
    }

    match cli.command {
        Command::List { timeout } => {
            let sources = discover(&ndi, Duration::from_secs(timeout), &stopping)?;
            for source in sources {
                println!("{}", source.name());
            }
            Ok(())
        }
        Command::Send {
            name,
            duration,
            fps,
        } => signal::send(
            &ndi,
            &name,
            fps,
            duration.map(Duration::from_secs),
            &stopping,
        ),
        Command::Probe {
            source,
            duration,
            timeout,
            expect_test_signal,
            expect_fps,
        } => {
            let sources = discover(&ndi, Duration::from_secs(timeout), &stopping)?;
            check_probe_interrupt(&stopping)?;
            let source = select_source(&sources, &source)?;
            probe(
                &ndi,
                source,
                Duration::from_secs(duration),
                expect_test_signal || expect_fps.is_some(),
                expect_fps,
                &stopping,
            )
        }
        #[cfg(feature = "player")]
        Command::Receive {
            source,
            timeout,
            mute,
        } => {
            let sources = discover(&ndi, Duration::from_secs(timeout), &stopping)?;
            if stopping.load(Ordering::Relaxed) {
                return Ok(());
            }
            player::play(&ndi, select_source(&sources, &source)?, mute, &stopping)
        }
    }
}

fn open_runtime(directory: Option<&Path>) -> Result<Ndi> {
    let mut options = RuntimeOptions::new();
    if let Some(directory) = directory {
        let library = match std::env::consts::OS {
            "macos" => "libndi.dylib",
            "linux" => "libndi.so.6",
            _ => return Err("--runtime-dir is supported on macOS and Linux".into()),
        };
        let path = directory.join(library);
        let absolute = path
            .canonicalize()
            .map_err(|error| format!("cannot find NDI 6 runtime at {}: {error}", path.display()))?;
        options = options.library_path(absolute);
    }
    Ndi::with_options(&options).map_err(|error| {
        format!("cannot initialize NDI 6 runtime: {error}. Use --runtime-dir to select it").into()
    })
}

fn discover(ndi: &Ndi, timeout: Duration, stopping: &AtomicBool) -> Result<Vec<Source>> {
    let finder = Finder::new(ndi, &FinderOptions::new().show_local_sources(true))?;
    let mut watch = finder.watch();
    let deadline = Instant::now()
        .checked_add(timeout)
        .ok_or("discovery timeout is too large")?;
    while !stopping.load(Ordering::Relaxed) {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        watch.wait_for_change(remaining.min(POLL))?;
    }
    let mut sources = watch.current_sources()?;
    sources.sort_by(|left, right| left.name().cmp(right.name()));
    Ok(sources)
}

fn select_source<'a>(sources: &'a [Source], requested: &str) -> Result<&'a Source> {
    let mut matches: Vec<_> = sources
        .iter()
        .filter(|source| source.name() == requested)
        .collect();
    if matches.is_empty() {
        matches = sources
            .iter()
            .filter(|source| {
                source
                    .name()
                    .split_once(" (")
                    .and_then(|(_, name)| name.strip_suffix(')'))
                    == Some(requested)
            })
            .collect();
    }
    match matches.as_slice() {
        [source] => Ok(source),
        [] => Err(format!("NDI source {requested:?} was not found").into()),
        _ => {
            let names: Vec<_> = matches.iter().map(|source| source.name()).collect();
            Err(format!("ambiguous NDI source {requested:?}: {}", names.join(", ")).into())
        }
    }
}

fn retry_receiver(
    receiver: &Receiver<impl ReceiverMode>,
    finder: &Finder,
    source_name: &str,
) -> Result<bool> {
    let candidates = finder.current_sources()?;
    let mut exact = candidates
        .iter()
        .filter(|source| source.name() == source_name);
    if let (Some(_), None) = (exact.next(), exact.next()) {
        // A new sender can reuse the previous endpoint while discovery still lists it.
        // Resolve by the complete name instead of reconnecting to that endpoint.
        receiver.connect_to(&Source::new(source_name)?);
        Ok(true)
    } else {
        receiver.disconnect();
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_name_must_be_unique() {
        let sources = [
            Source::new("Studio (Testsignal)").unwrap(),
            Source::new("Regie (Testsignal)").unwrap(),
        ];
        let error = select_source(&sources, "Testsignal")
            .unwrap_err()
            .to_string();
        assert!(error.contains("ambiguous"));
        assert!(error.contains("Studio (Testsignal)"));
        assert!(error.contains("Regie (Testsignal)"));
        assert_eq!(
            select_source(&sources, "Regie (Testsignal)")
                .unwrap()
                .name(),
            "Regie (Testsignal)"
        );
    }
}

#[derive(Default)]
struct Stream {
    frames: u64,
    last_frame: Option<Instant>,
    last_timecode: Option<i64>,
}

impl Stream {
    fn observe(&mut self, timecode: i64, check_timing: bool) -> Result<()> {
        let now = Instant::now();
        if check_timing
            && let (Some(previous), Some(last_frame)) = (self.last_timecode, self.last_frame)
            && now.duration_since(last_frame) < MAX_MEDIA_GAP
            && timecode <= previous
        {
            return Err(format!("timecode did not advance ({previous} -> {timecode})").into());
        }
        self.frames += 1;
        self.last_frame = Some(now);
        self.last_timecode = Some(timecode);
        Ok(())
    }

    fn is_recent(&self) -> bool {
        self.last_frame
            .is_some_and(|last| last.elapsed() < MAX_MEDIA_GAP)
    }
}

fn probe(
    ndi: &Ndi,
    source: &Source,
    duration: Duration,
    expect_signal: bool,
    expect_fps: Option<Rate>,
    stopping: &AtomicBool,
) -> Result<()> {
    let finder = Finder::new(ndi, &FinderOptions::new().show_local_sources(true))?;
    let receiver = Receiver::new(
        ndi,
        &ReceiverOptions::new(source.clone()).color_format(ReceiverColorFormat::UyvyBgra),
    )?;
    println!("Receiving {}", source.name());
    let deadline = Instant::now()
        .checked_add(duration)
        .ok_or("capture duration is too large")?;
    let (mut video, mut audio) = (Stream::default(), Stream::default());
    let mut had_media = false;
    let mut next_retry = Instant::now() + MAX_MEDIA_GAP;

    while !stopping.load(Ordering::Relaxed) {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match receiver.capture_any_ref(remaining.min(POLL)) {
            Ok(Some(ReceiverItemRef::Video(frame))) => {
                let rate = frame.frame_rate();
                let timestamp = frame.timestamp().map(|timestamp| timestamp.ticks());
                if expect_signal && !signal::valid_video(&frame, expect_fps) {
                    return Err(
                        "unexpected test video format, frame rate or missing timestamp".into(),
                    );
                }
                if !video.is_recent() {
                    println!(
                        "Video: {}x{} {:?}, {}/{} fps, timecode {}, timestamp {:?}",
                        frame.width(),
                        frame.height(),
                        frame.pixel_format(),
                        rate.numerator(),
                        rate.denominator(),
                        frame.timecode().ticks(),
                        timestamp
                    );
                }
                video.observe(frame.timecode().ticks(), expect_signal)?;
            }
            Ok(Some(ReceiverItemRef::Audio(frame))) => {
                let timestamp = frame.timestamp().map(|timestamp| timestamp.ticks());
                if expect_signal && !signal::valid_audio(&frame) {
                    return Err("unexpected test audio format or missing timestamp".into());
                }
                if !audio.is_recent() {
                    println!(
                        "Audio: {} Hz, {} channels, {} samples, timecode {}, timestamp {:?}",
                        frame.sample_rate(),
                        frame.num_channels(),
                        frame.num_samples(),
                        frame.timecode().ticks(),
                        timestamp
                    );
                }
                audio.observe(frame.timecode().ticks(), expect_signal)?;
            }
            Err(grafton_ndi::Error::ConnectionLost) => {
                video.last_frame = None;
                audio.last_frame = None;
                // The SDK can report repeated errors without waiting for the capture timeout.
                std::thread::sleep(remaining.min(POLL));
            }
            Err(error) => return Err(error.into()),
            Ok(_) => {}
        }
        let has_media = video.is_recent() && audio.is_recent();
        if has_media && !had_media {
            println!("Video and audio active");
        } else if had_media && !has_media {
            println!("Video or audio interrupted");
            if !video.is_recent() && !audio.is_recent() {
                receiver.disconnect();
            }
            next_retry = Instant::now();
        }
        if !has_media && Instant::now() >= next_retry {
            retry_receiver(&receiver, &finder, source.name())?;
            next_retry = Instant::now() + RECONNECT_INTERVAL;
        }
        had_media = has_media;
    }

    check_probe_interrupt(stopping)?;
    if !video.is_recent() || !audio.is_recent() {
        return Err(format!(
            "source did not deliver both video and audio at the end of capture ({} video, {} audio)",
            video.frames, audio.frames
        ).into());
    }
    println!(
        "Received {} video frames and {} audio frames",
        video.frames, audio.frames
    );
    Ok(())
}
