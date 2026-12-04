use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

// All runtime tests share the local discovery service and network interfaces.
static NDI_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn command() -> Command {
    Command::new(env!("CARGO_BIN_EXE_virtual-ndi"))
}

#[test]
fn explicit_missing_runtime_reports_the_path() {
    let path = std::env::temp_dir().join(format!("virtual-ndi-missing-{}", std::process::id()));
    assert!(!path.exists());
    let output = command()
        .arg("--runtime-dir")
        .arg(&path)
        .arg("list")
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(error.contains("cannot find NDI 6 runtime"), "{error}");
    assert!(error.contains(&*path.to_string_lossy()), "{error}");
}

struct Process {
    child: Child,
    lines: Receiver<String>,
    log: Vec<String>,
}

impl Process {
    fn start(args: &[&str]) -> Self {
        Self::spawn(command().args(args))
    }

    fn spawn(command: &mut Command) -> Self {
        let mut child = command.stdout(Stdio::piped()).spawn().unwrap();
        let reader = BufReader::new(child.stdout.take().unwrap());
        let (sender, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in reader.lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            lines,
            log: Vec::new(),
        }
    }

    fn wait_for(&mut self, text: &str, seconds: u64) -> String {
        let deadline = Instant::now() + Duration::from_secs(seconds);
        loop {
            let time = deadline.saturating_duration_since(Instant::now());
            let line = self.lines.recv_timeout(time).unwrap_or_else(|error| {
                panic!("waiting for {text:?}: {error}. Output: {:?}", self.log)
            });
            let matches = line.contains(text);
            self.log.push(line.clone());
            if matches {
                return line;
            }
        }
    }

    fn expect_success(&mut self) {
        self.expect_exit(0);
    }

    fn expect_exit(&mut self, code: i32) {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert_eq!(
                    status.code(),
                    Some(code),
                    "{status}. Output: {:?}",
                    self.log
                );
                return;
            }
            assert!(
                Instant::now() < deadline,
                "process did not exit: {:?}",
                self.log
            );
            thread::sleep(Duration::from_millis(25));
        }
    }

    fn terminate(&mut self) {
        self.send_term();
        self.expect_success();
    }

    fn send_term(&self) {
        assert!(
            Command::new("kill")
                .args(["-TERM", &self.child.id().to_string()])
                .status()
                .unwrap()
                .success()
        );
    }
}

#[cfg(feature = "player")]
#[test]
#[ignore = "requires a local NDI 6 runtime and working NDI discovery"]
fn player_renders_and_resumes_after_sender_restarts() {
    let _guard = NDI_TEST.lock().unwrap_or_else(|error| error.into_inner());
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let name = format!("virtual-ndi-player-{}-{stamp}", std::process::id());
    let mut sender = Process::start(&["send", "--name", &name, "--fps", "29.97"]);
    let ready = sender.wait_for("Sending ", 5);
    let source = ready.strip_prefix("Sending ").unwrap();
    let mut player = Process::spawn(
        command()
            .env("SDL_VIDEODRIVER", "dummy")
            .env("SDL_AUDIODRIVER", "dummy")
            .args(["receive", "--source", source, "--timeout", "3"]),
    );
    wait_for_playback(&mut player);

    sender.terminate();
    player.wait_for("Signal interrupted:", 5);

    // Let discovery retire the old announcement before introducing the other source.
    let listing = command().args(["list", "--timeout", "3"]).output().unwrap();
    assert!(listing.status.success());
    assert!(
        !String::from_utf8_lossy(&listing.stdout)
            .lines()
            .any(|name| name == source)
    );
    player.log.extend(player.lines.try_iter());

    // This sender's short name matches the original source's complete name.
    let mut other_sender = Process::start(&["send", "--name", source]);
    let other_ready = other_sender.wait_for("Sending ", 5);
    let other_source = other_ready.strip_prefix("Sending ").unwrap();
    assert_ne!(other_source, source);
    let mut listing = Process::start(&["list", "--timeout", "3"]);
    assert_eq!(listing.wait_for(other_source, 5), other_source);
    listing.expect_success();
    match player.lines.recv_timeout(Duration::from_secs(3)) {
        Err(mpsc::RecvTimeoutError::Timeout) => {}
        result => panic!("expected the player to stay disconnected, got {result:?}"),
    }
    other_sender.terminate();

    let mut replacement = Process::start(&["send", "--name", &name, "--fps", "59.94"]);
    assert_eq!(replacement.wait_for("Sending ", 5), ready);
    wait_for_playback(&mut player);
    player.terminate();
    replacement.terminate();
}

#[cfg(feature = "player")]
fn wait_for_playback(player: &mut Process) {
    let start = player.log.len();
    player.wait_for("Video: 1920x1080", 10);
    let audio = "Audio: 48000 Hz, 2 channels";
    if !player.log[start..].iter().any(|line| line.contains(audio)) {
        player.wait_for(audio, 5);
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[test]
#[ignore = "requires a local NDI 6 runtime and working NDI discovery"]
fn discovers_validates_and_reconnects_across_processes() {
    let _guard = NDI_TEST.lock().unwrap_or_else(|error| error.into_inner());
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let name = format!("virtual-ndi-smoke-{}-{stamp}", std::process::id());
    let mut sender = Process::start(&["send", "--name", &name]);
    let ready = sender.wait_for("Sending ", 5);
    let source = ready.strip_prefix("Sending ").unwrap();
    let mut listing = Process::start(&["list", "--timeout", "3"]);
    assert_eq!(listing.wait_for(source, 5), source);
    listing.expect_success();

    let mut probe = Process::start(&[
        "probe",
        "--source",
        source,
        "--timeout",
        "3",
        "--duration",
        "12",
        "--expect-test-signal",
    ]);
    probe.wait_for("Video and audio active", 7);
    assert!(
        probe
            .log
            .iter()
            .any(|line| line.contains("1920x1080 Uyvy, 25/1 fps"))
    );
    assert!(
        probe
            .log
            .iter()
            .any(|line| line.contains("48000 Hz, 2 channels"))
    );
    sender.terminate();
    probe.wait_for("Video or audio interrupted", 5);
    let mut replacement = Process::start(&["send", "--name", &name]);
    assert_eq!(replacement.wait_for("Sending ", 5), ready);
    probe.wait_for("Video and audio active", 6);
    probe.wait_for("Received ", 14);
    probe.expect_success();

    let mut interrupted = Process::start(&[
        "probe",
        "--source",
        source,
        "--timeout",
        "2",
        "--duration",
        "10",
    ]);
    interrupted.wait_for("Video and audio active", 7);
    interrupted.send_term();
    interrupted.expect_exit(130);
    replacement.terminate();

    let output = command()
        .args([
            "probe",
            "--source",
            source,
            "--timeout",
            "1",
            "--duration",
            "1",
        ])
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(
        error.contains("was not found") || error.contains("did not deliver"),
        "{error}"
    );
}

#[test]
fn invalid_frame_rates_are_rejected_before_loading_runtime() {
    for value in ["0", "30000/0", "NaN", "241", "-25", "0.5"] {
        let output = command().args(["send", "--fps", value]).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{value}");
    }
    let help = command().args(["send", "--help"]).output().unwrap();
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("--fps"));
}

#[test]
#[ignore = "requires a local NDI 6 runtime and working NDI discovery"]
fn fractional_and_integer_rates_send_and_probe() {
    let _guard = NDI_TEST.lock().unwrap_or_else(|error| error.into_inner());
    for (argument, exact) in [
        ("24", "24/1"),
        ("23.976", "24000/1001"),
        ("29.97", "30000/1001"),
        ("60000/1001", "60000/1001"),
    ] {
        let name = format!(
            "virtual-ndi-rate-{}-{}",
            std::process::id(),
            argument.replace('/', "-")
        );
        let mut sender = Process::start(&["send", "--name", &name, "--fps", argument]);
        let ready = sender.wait_for("Sending ", 5);
        let source = ready.strip_prefix("Sending ").unwrap();
        let mut probe = Process::start(&[
            "probe",
            "--source",
            source,
            "--timeout",
            "5",
            "--duration",
            "2",
            "--expect-fps",
            argument,
        ]);
        probe.wait_for("Video and audio active", 10);
        assert!(
            probe
                .log
                .iter()
                .any(|line| line.contains(&format!("{exact} fps"))),
            "{:?}",
            probe.log
        );
        probe.wait_for("Received ", 5);
        probe.expect_success();
        // A declared mismatch must fail, even without --expect-test-signal.
        let wrong = command()
            .args([
                "probe",
                "--source",
                source,
                "--timeout",
                "3",
                "--duration",
                "2",
                "--expect-fps",
                "50",
            ])
            .output()
            .unwrap();
        assert!(!wrong.status.success());
        assert!(String::from_utf8_lossy(&wrong.stderr).contains("unexpected test video"));
        sender.terminate();
    }
}
