//! CoreAudio can block in startup OR teardown. A thread cannot safely be killed;
//! a supervised instance of this same signed executable can be killed and reaped.
//! Audio stays in anonymous pipes: bounded JSON headers followed by f32 LE PCM.
#[cfg(not(target_os = "macos"))]
use super::Recording;
use super::{Command, Event, Reply};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::{
    io::{BufRead, BufReader, Read},
    process::{Child, ChildStdin, Command as ProcessCommand, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

const START_TIMEOUT: Duration = Duration::from_secs(3); // two bounded startup attempts
const STOP_TIMEOUT: Duration = Duration::from_secs(3);
const EXIT_TIMEOUT: Duration = Duration::from_millis(300);
#[cfg(any(not(target_os = "macos"), test))]
const MAX_SAMPLES: usize = 16_000 * 120;
fn default_sample_rate() -> u32 {
    16_000
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Header {
    Prepared,
    Stage {
        stage: String,
    },
    Started {
        error: Option<String>,
    },
    Stopped {
        #[serde(default = "default_sample_rate")]
        sample_rate: u32,
        samples: usize,
        error: Option<String>,
    },
    Preview {
        #[serde(default = "default_sample_rate")]
        sample_rate: u32,
        samples: usize,
        error: Option<String>,
    },
    Utterance {
        #[serde(default)]
        end: f64,
        sample_rate: u32,
        samples: usize,
        error: Option<String>,
    },
    Candidate { end: f64, sample_rate: u32, samples: usize },
    SpeechStarted,
    AmbientIdle,
    Meter {
        level: f32,
    },
    Failed {
        message: String,
    },
}

#[cfg(any(not(target_os = "macos"), test))]
fn write_event(out: &mut impl Write, event: Event) -> Result<(), String> {
    let (header, pcm) = match event {
        Event::Prepared => (Header::Prepared, None),
        Event::Stage(stage) => (Header::Stage { stage }, None),
        Event::Started(result) => (
            Header::Started {
                error: result.err(),
            },
            None,
        ),
        Event::Stopped(result) => match result {
            Ok(samples) => (
                Header::Stopped {
                    sample_rate: 16_000,
                    samples: samples.len(),
                    error: None,
                },
                Some(samples),
            ),
            Err(error) => (
                Header::Stopped {
                    sample_rate: 16_000,
                    samples: 0,
                    error: Some(error),
                },
                None,
            ),
        },
        Event::Preview(result) => match result {
            Ok(samples) => (
                Header::Preview {
                    sample_rate: 16_000,
                    samples: samples.len(),
                    error: None,
                },
                Some(samples),
            ),
            Err(error) => (
                Header::Preview {
                    sample_rate: 16_000,
                    samples: 0,
                    error: Some(error),
                },
                None,
            ),
        },
        Event::Utterance(result, end) => match result {
            Ok(samples) => (
                Header::Utterance { end, sample_rate: 16_000, samples: samples.len(), error: None },
                Some(samples),
            ),
            Err(error) => (
                Header::Utterance { end, sample_rate: 16_000, samples: 0, error: Some(error) },
                None,
            ),
        },
        Event::Candidate(samples, end) => (
            Header::Candidate { end, sample_rate: 16_000, samples: samples.len() }, Some(samples)
        ),
        Event::SpeechStarted => (Header::SpeechStarted, None),
        Event::AmbientIdle => (Header::AmbientIdle, None),
        Event::Meter(level) => (Header::Meter { level }, None),
        Event::Failed(message) => (Header::Failed { message }, None),
    };
    serde_json::to_writer(&mut *out, &header).map_err(|e| e.to_string())?;
    out.write_all(b"\n").map_err(|e| e.to_string())?;
    if let Some(samples) = pcm {
        if samples.len() > MAX_SAMPLES {
            return Err("Microphone frame exceeded the recording limit".into());
        }
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        out.write_all(&bytes).map_err(|e| e.to_string())?;
    }
    out.flush().map_err(|e| e.to_string())
}

fn read_event(input: &mut impl BufRead) -> Result<Event, String> {
    let mut line = Vec::new();
    let count = input
        .take(8193)
        .read_until(b'\n', &mut line)
        .map_err(|e| e.to_string())?;
    if count == 0 {
        return Err("Microphone process exited".into());
    }
    if count > 8192 || line.last() != Some(&b'\n') {
        return Err("Invalid microphone protocol header".into());
    }
    let header: Header =
        serde_json::from_slice(&line).map_err(|_| "Invalid microphone protocol response")?;
    let mut samples = |length: usize,
                       error: Option<String>,
                       rate: u32|
     -> Result<Result<Vec<f32>, String>, String> {
        if !(8_000..=192_000).contains(&rate) || length > rate as usize * 120 {
            return Err("Microphone frame exceeded the recording limit".into());
        }
        if let Some(error) = error {
            if length != 0 {
                return Err("Invalid microphone error frame".into());
            }
            return Ok(Err(error));
        }
        let mut bytes = vec![0; length * 4];
        input
            .read_exact(&mut bytes)
            .map_err(|_| "Microphone process stopped while sending audio")?;
        let pcm: Vec<_> = bytes
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
            .collect();
        if pcm.iter().any(|value| !value.is_finite()) {
            return Err("Microphone returned invalid audio samples".into());
        }
        Ok(super::resample(&pcm, rate))
    };
    Ok(match header {
        Header::Prepared => Event::Prepared,
        Header::Stage { stage } => Event::Stage(stage),
        Header::Started { error } => Event::Started(error.map_or(Ok(()), Err)),
        Header::Stopped {
            samples: length,
            sample_rate,
            error,
        } => Event::Stopped(samples(length, error, sample_rate)?),
        Header::Preview {
            samples: length,
            sample_rate,
            error,
        } => Event::Preview(samples(length, error, sample_rate)?),
        Header::Utterance { end, samples: length, sample_rate, error } => {
            Event::Utterance(samples(length, error, sample_rate)?, end)
        }
        Header::Candidate { end, sample_rate, samples: length } => {
            Event::Candidate(samples(length, None, sample_rate)??, end)
        }
        Header::SpeechStarted => Event::SpeechStarted,
        Header::AmbientIdle => Event::AmbientIdle,
        Header::Meter { level } => Event::Meter(level),
        Header::Failed { message } => Event::Failed(message),
    })
}

/// Execute the signed native recorder in place, preserving pipes and PID.
#[cfg(target_os = "macos")]
pub fn run_worker() -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    let error = ProcessCommand::new(crate::engine::helper())
        .arg(
            if std::env::args().any(|arg| arg == "--prepared-recorder") {
                "--record-service"
            } else {
                "--record"
            },
        )
        .exec();
    Err(format!("Cannot start native microphone recorder: {error}"))
}

/// Entry point before Tauri initialization. This process owns one recording only.
#[cfg(not(target_os = "macos"))]
pub fn run_worker() -> Result<(), String> {
    let (tx, commands) = mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else {
                break;
            };
            if tx.send(line).is_err() {
                break;
            }
        }
        // Parent died/closed the pipe. Release hardware even if the audio
        // thread is stuck in a driver call or a destructor.
        std::process::exit(0);
    });
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    let permission = super::microphone_permission();
    write_event(
        &mut out,
        Event::Stage(format!(
            "recorder pid={} permission={permission}",
            std::process::id()
        )),
    )?;
    if permission != "authorized" {
        let message = if permission == "restricted" {
            "Microphone access is restricted by macOS."
        } else {
            "Enable microphone access in Selflayer Settings."
        };
        write_event(&mut out, Event::Started(Err(message.into())))?;
        return Ok(());
    }
    let recording = match Recording::start(|stage| {
        let _ = write_event(&mut out, Event::Stage(stage.into()));
    }) {
        Ok(recording) => recording,
        Err(error) => {
            write_event(&mut out, Event::Started(Err(error)))?;
            return Ok(());
        }
    };
    write_event(&mut out, Event::Stage("waiting for audio frames".into()))?;
    let mut ready = false;
    loop {
        match commands.recv_timeout(Duration::from_millis(80)) {
            Ok(command) if command == "preview" => {
                write_event(&mut out, Event::Preview(recording.snapshot_recent(None)))?
            }
            Ok(command) if command == "stop" => {
                // Send completed audio before destruction, then let CoreAudio
                // stop/uninitialize/dispose normally. The supervisor bounds
                // teardown separately if a driver blocks.
                write_event(&mut out, Event::Stopped(recording.snapshot_recent(None)))?;
                return Ok(());
            }
            Ok(_) => return Err("Unknown microphone command".into()),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let error = recording
                    .error
                    .lock()
                    .map_err(|_| "Microphone state lock failed")?
                    .clone();
                if let Some(error) = error {
                    write_event(&mut out, Event::Failed(error))?;
                    return Ok(());
                }
                // AudioUnitStart succeeding does not prove the device is
                // delivering audio. Keep the startup deadline until it does.
                if !ready && recording.has_frames() {
                    write_event(&mut out, Event::Started(Ok(())))?;
                    ready = true;
                }
                if ready {
                    write_event(&mut out, Event::Meter(recording.meter()))?;
                }
            }
        }
    }
}

struct RecorderProcess {
    reusable: bool,
    hands_free: bool,
    child: Child,
    input: ChildStdin,
    replies: mpsc::Receiver<Result<Event, String>>,
    reader: Option<std::thread::JoinHandle<()>>,
    stop_sent: bool,
    finished: bool,
}
impl RecorderProcess {
    fn spawn(mut command: ProcessCommand) -> Result<Self, String> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("Cannot start microphone process: {e}"))?;
        let input = child.stdin.take().ok_or("Microphone input pipe missing")?;
        let output = child
            .stdout
            .take()
            .ok_or("Microphone output pipe missing")?;
        let (tx, replies) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            let mut output = BufReader::new(output);
            loop {
                let result = read_event(&mut output);
                let failed = result.is_err();
                if tx.send(result).is_err() || failed {
                    break;
                }
            }
        });
        Ok(Self {
            reusable: false,
            hands_free: false,
            child,
            input,
            replies,
            reader: Some(reader),
            stop_sent: false,
            finished: false,
        })
    }
    fn command(&mut self, command: &str) -> Result<(), String> {
        if command == "stop" {
            self.stop_sent = true;
        }
        writeln!(self.input, "{command}").map_err(|_| "Microphone process stopped".into())
    }
    fn begin(&mut self, hands_free: bool) -> Result<(), String> {
        self.stop_sent = false;
        self.finished = false;
        self.hands_free = hands_free;
        if self.reusable {
            self.command(if hands_free { "start-ambient" } else { "start" })?;
        }
        Ok(())
    }

    fn shutdown(&mut self) -> bool {
        // SIGKILL after every successful take interrupts native AU teardown.
        // Keep stdin open while waiting: its EOF watchdog exits immediately.
        if self.reusable {
            let _ = self.command("quit");
        } else if !self.finished && !self.stop_sent {
            let _ = self.command("stop");
        }
        let deadline = Instant::now() + EXIT_TIMEOUT;
        while matches!(self.child.try_wait(), Ok(None)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let graceful = matches!(self.child.try_wait(), Ok(Some(_)));
        if !graceful {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        graceful
    }
}
impl Drop for RecorderProcess {
    fn drop(&mut self) {
        self.shutdown();
    }
}

enum Stage {
    Starting(Instant, bool),
    Recording(Instant),
    Stopping(Instant),
}

fn recorder_command() -> Result<ProcessCommand, String> {
    let mut command = ProcessCommand::new(std::env::current_exe().map_err(|e| e.to_string())?);
    command.arg("--record-worker");
    #[cfg(target_os = "macos")]
    command.arg("--prepared-recorder");
    Ok(command)
}
pub fn start_worker(active: Arc<AtomicU64>) -> (mpsc::Sender<Command>, mpsc::Receiver<Reply>) {
    spawn_worker(
        active,
        || RecorderProcess::spawn(recorder_command()?),
        START_TIMEOUT,
        cfg!(target_os = "macos"),
    )
}

/// A key release finalizes a requested capture, even before its ready reply.
/// Only a brief modifier tap still inside the chord delay has no take to finish.
pub fn stop_on_release(
    armed: &mut Option<(u64, Instant)>,
    active: &AtomicU64,
    commands: &mpsc::Sender<Command>,
) -> Result<bool, String> {
    if armed.take().is_some() {
        active.fetch_add(1, Ordering::SeqCst);
        return Ok(false);
    }
    commands
        .send(Command::Stop(active.load(Ordering::SeqCst)))
        .map_err(|_| "Microphone worker stopped. Hold your shortcut to retry.".to_string())?;
    Ok(true)
}

fn spawn_worker(
    active: Arc<AtomicU64>,
    mut spawn: impl FnMut() -> Result<RecorderProcess, String> + Send + 'static,
    startup_timeout: Duration,
    reusable: bool,
) -> (mpsc::Sender<Command>, mpsc::Receiver<Reply>) {
    let (tx, commands) = mpsc::channel();
    let (out, replies) = mpsc::channel();
    std::thread::Builder::new()
        .name("microphone-supervisor".into())
        .spawn(move || {
            let mut factory = || {
                let mut process = spawn()?;
                process.reusable = reusable;
                Ok::<_, String>(process)
            };
            let mut recording: Option<(u64, RecorderProcess, Stage)> = None;
            let mut standby: Option<(RecorderProcess, Option<Instant>)> = None;
            let mut warm_requested = reusable;
            loop {
                if recording
                    .as_ref()
                    .is_some_and(|(id, _, _)| *id != active.load(Ordering::SeqCst))
                {
                    recording = None; // stop/reap; force-kill only a blocked driver
                    warm_requested = reusable;
                }
                if recording.is_none() && standby.is_none() && warm_requested {
                    warm_requested = false;
                    if let Ok(process) = factory() {
                        standby = Some((process, Some(Instant::now())));
                    }
                }
                let mut discard_standby = false;
                if let Some((process, warming)) = standby.as_mut() {
                    for reply in process.replies.try_iter() {
                        let event = match reply {
                            Ok(Event::Prepared) => {
                                *warming = None;
                                Event::Stage(format!(
                                    "recorder pid={} standby=ready capture=false",
                                    process.child.id()
                                ))
                            }
                            Ok(Event::Stage(stage)) => Event::Stage(stage),
                            _ => {
                                discard_standby = true;
                                break;
                            }
                        };
                        let _ = out.send(Reply {
                            generation: active.load(Ordering::SeqCst),
                            event,
                        });
                    }
                    discard_standby |= warming.is_some_and(|at| at.elapsed() >= startup_timeout);
                }
                if discard_standby {
                    standby = None;
                    let _ = out.send(Reply {
                        generation: active.load(Ordering::SeqCst),
                        event: Event::Stage(
                            "Prepared recorder reset; next hold will reopen the device".into(),
                        ),
                    });
                }
                match commands.recv_timeout(Duration::from_millis(15)) {
                    Ok(command @ (Command::Start(id) | Command::StartAmbient(id)))
                        if id == active.load(Ordering::SeqCst) =>
                    {
                        recording = None;
                        if id != active.load(Ordering::SeqCst) {
                            continue;
                        }
                        let prepared = standby
                            .take()
                            .map(|(process, _)| Ok(process))
                            .unwrap_or_else(&mut factory);
                        match prepared.and_then(|mut process| {
                            process.begin(matches!(command, Command::StartAmbient(_)))?;
                            Ok(process)
                        }) {
                            Ok(process) => {
                                recording =
                                    Some((id, process, Stage::Starting(Instant::now(), false)))
                            }
                            Err(error) => {
                                let _ = out.send(Reply {
                                    generation: id,
                                    event: Event::Started(Err(error)),
                                });
                            }
                        }
                    }
                    Ok(Command::Confirm(requested, end)) => {
                        if let Some((id, process, Stage::Recording(_))) = recording.as_mut() {
                            if *id == requested && *id == active.load(Ordering::SeqCst) {
                                // Optional acceleration. A dropped hint simply uses the longer pause.
                                let _ = process.command(&format!("confirm {end}"));
                            }
                        }
                    }
                    Ok(command @ (Command::Stop(_) | Command::Preview(_))) => {
                        let (requested, name) = match command {
                            Command::Stop(id) => (id, "stop"),
                            Command::Preview(id) => (id, "preview"),
                            _ => unreachable!(),
                        };
                        if let Some((id, process, stage)) = recording.as_mut() {
                            if requested == *id && *id == active.load(Ordering::SeqCst) {
                                if let Err(error) = process.command(name) {
                                    let _ = out.send(Reply {
                                        generation: *id,
                                        event: Event::Failed(error),
                                    });
                                    recording = None;
                                } else if name == "stop" {
                                    *stage = Stage::Stopping(Instant::now());
                                }
                            }
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    _ => (),
                }
                let Some((id, process, stage)) = recording.as_mut() else {
                    continue;
                };
                if *id != active.load(Ordering::SeqCst) {
                    recording = None;
                    warm_requested = reusable;
                    continue;
                }
                let generation = *id;
                let mut terminal = None;
                for reply in process.replies.try_iter() {
                    let event = match reply {
                        Ok(event) => event,
                        Err(error) => Event::Failed(error),
                    };
                    if matches!(event, Event::Prepared) {
                        continue;
                    }
                    if matches!(event, Event::Started(Ok(())))
                        && matches!(stage, Stage::Starting(..))
                    {
                        *stage = Stage::Recording(Instant::now());
                    }
                    if matches!(
                        event,
                        Event::Stopped(_) | Event::AmbientIdle | Event::Failed(_) | Event::Started(Err(_))
                    ) {
                        process.finished = true;
                        terminal = Some(event);
                        break;
                    }
                    if *id == active.load(Ordering::SeqCst)
                        && out
                            .send(Reply {
                                generation: *id,
                                event,
                            })
                            .is_err()
                    {
                        return;
                    }
                }
                if let Some(event) = terminal {
                    if reusable && matches!(event, Event::Stopped(Ok(_))) {
                        let (_, mut process, _) = recording.take().unwrap();
                        let pid = process.child.id();
                        process.finished = false;
                        process.stop_sent = false;
                        standby = Some((process, None));
                        if generation == active.load(Ordering::SeqCst) {
                            let _ = out.send(Reply {
                                generation,
                                event: Event::Stage(format!(
                                    "recorder pid={pid} standby=paused capture=false"
                                )),
                            });
                            if out.send(Reply { generation, event }).is_err() {
                                return;
                            }
                        }
                        continue;
                    }
                    // A terminal reply promises that hardware ownership has
                    // ended, including when CoreAudio teardown is blocked.
                    let pid = process.child.id();
                    let graceful = process.shutdown();
                    recording = None;
                    if generation == active.load(Ordering::SeqCst) {
                        let _ = out.send(Reply {
                            generation,
                            event: Event::Stage(format!(
                                "recorder pid={pid} shutdown={}",
                                if graceful { "clean" } else { "forced" }
                            )),
                        });
                    }
                    if generation == active.load(Ordering::SeqCst)
                        && out.send(Reply { generation, event }).is_err()
                    {
                        return;
                    }
                    continue;
                }
                // Drain readiness/completion before checking the clock: an
                // already-delivered reply wins even if this thread ran late.
                if matches!(stage, Stage::Starting(at, false) if at.elapsed() >= startup_timeout) {
                    let generation = *id;
                    let hands_free = process.hands_free;
                    recording = None;
                    if generation != active.load(Ordering::SeqCst) {
                        continue;
                    }
                    match factory().and_then(|mut process| {
                        process.begin(hands_free)?;
                        Ok(process)
                    }) {
                        Ok(process) => {
                            recording =
                                Some((generation, process, Stage::Starting(Instant::now(), true)));
                            let _ = out.send(Reply {
                                generation,
                                event: Event::Stage("startup reset; retrying once".into()),
                            });
                        }
                        Err(error) => {
                            let _ = out.send(Reply {
                                generation,
                                event: Event::Failed(error),
                            });
                        }
                    }
                    continue;
                }
                let timeout = match stage {
                    Stage::Starting(at, _) if at.elapsed() >= startup_timeout => Some(
                        "Microphone startup stalled. Recorder reset; hold your shortcut to retry.",
                    ),
                    Stage::Stopping(at) if at.elapsed() >= STOP_TIMEOUT => Some(
                        "Microphone stop stalled. Recorder reset; hold your shortcut to retry.",
                    ),
                    Stage::Recording(at) if !process.hands_free && at.elapsed() >= Duration::from_secs(125) => {
                        Some("Recording limit reached. Hold your shortcut to try again.")
                    }
                    _ => None,
                };
                if let Some(error) = timeout {
                    let generation = *id;
                    recording = None;
                    let _ = out.send(Reply {
                        generation,
                        event: Event::Failed(error.into()),
                    });
                    continue;
                }
            }
        })
        .expect("microphone supervisor thread");
    (tx, replies)
}

/// Hardware acceptance check: no ASR, paste, files, or retained recordings.
pub fn check_microphone(
    cycles: u32,
    hold_ms: u64,
    gap_ms: u64,
    cancel_between: bool,
) -> Result<serde_json::Value, String> {
    if !(1..=20).contains(&cycles) {
        return Err("Choose between 1 and 20 microphone checks".into());
    }
    if !(100..=30_000).contains(&hold_ms) || gap_ms > 60_000 {
        return Err("Use a 100..30000 ms hold and a 0..60000 ms gap".into());
    }
    let active = Arc::new(AtomicU64::new(0));
    let (commands, replies) = start_worker(active.clone());
    let mut checks = Vec::new();
    for cycle in 1..=cycles {
        if cycle > 1 {
            std::thread::sleep(Duration::from_millis(gap_ms));
        }
        let id = u64::from(cycle) * if cancel_between { 2 } else { 1 };
        let mut cancelled_stage = None;
        if cancel_between {
            active.store(id - 1, Ordering::SeqCst);
            commands
                .send(Command::Start(id - 1))
                .map_err(|e| e.to_string())?;
            loop {
                let reply = replies
                    .recv_timeout(Duration::from_secs(8))
                    .map_err(|e| e.to_string())?;
                if reply.generation != id - 1 {
                    continue;
                }
                match reply.event {
                    Event::Stage(stage) if stage == "starting input stream" => {
                        cancelled_stage = Some(stage);
                        break;
                    }
                    Event::Started(Ok(())) => {
                        cancelled_stage = Some("recording".into());
                        break;
                    }
                    Event::Started(Err(error)) | Event::Failed(error) => return Err(error),
                    _ => (),
                }
            }
        }
        active.store(id, Ordering::SeqCst);
        let started = Instant::now();
        commands
            .send(Command::Start(id))
            .map_err(|e| e.to_string())?;
        let mut ready_ms = None;
        let mut preview = false;
        let mut stages = Vec::new();
        loop {
            if started.elapsed() > Duration::from_secs(12) + Duration::from_millis(hold_ms) {
                return Err(format!("Microphone check {id} exceeded its deadline"));
            }
            let reply = replies
                .recv_timeout(START_TIMEOUT + Duration::from_secs(2))
                .map_err(|e| e.to_string())?;
            if reply.generation != id {
                continue;
            }
            match reply.event {
                Event::Started(Ok(())) => {
                    ready_ms = Some(started.elapsed().as_millis());
                    std::thread::sleep(Duration::from_millis(hold_ms));
                    commands
                        .send(Command::Preview(id))
                        .map_err(|e| e.to_string())?;
                }
                Event::Preview(Ok(samples)) => {
                    if samples.is_empty() {
                        return Err("Microphone opened but delivered no audio frames".into());
                    }
                    preview = true;
                    commands
                        .send(Command::Stop(id))
                        .map_err(|e| e.to_string())?;
                }
                Event::Stopped(Ok(samples)) => {
                    if !preview || samples.is_empty() {
                        return Err("Microphone did not complete recording".into());
                    }
                    checks.push(serde_json::json!({"cycle":cycle,"generation":id,"cancelled_start_at":cancelled_stage,"startup_ms":ready_ms,"samples":samples.len(),"ok":true,"stages":stages}));
                    break;
                }
                Event::Stage(stage) => stages.push(stage),
                Event::Failed(error)
                | Event::Started(Err(error))
                | Event::Preview(Err(error))
                | Event::Stopped(Err(error)) => {
                    return Err(format!(
                        "Microphone check {id}: {error}; last stage: {}",
                        stages.last().map_or("unknown", String::as_str)
                    ))
                }
                _ => (),
            }
        }
    }
    Ok(serde_json::json!({"microphone":true,"cycles":checks}))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::Cursor;

    const HUNG: &str = "while IFS= read -r ignored; do :; done";

    const WORKING: &str = r#"
printf '%s\n' '{"event":"started","error":null}'
while IFS= read -r command; do
    case "$command" in
        preview) printf '%s\n' '{"event":"preview","samples":1,"error":null}'; printf '\000\000\000\077';;
        stop) printf '%s\n' '{"event":"stopped","samples":1,"error":null}'; printf '\000\000\000\077'; while IFS= read -r ignored; do :; done;;
    esac
done
"#;

    #[test]
    fn successful_recording_finishes_native_cleanup_without_sigkill() {
        let mut command = ProcessCommand::new("/bin/sh");
        command.args(["-c", "read -r command; printf '%s\\n' '{\"event\":\"stopped\",\"samples\":0,\"error\":null}'; sleep .06; exit 0"]);
        let mut process = RecorderProcess::spawn(command).unwrap();
        let pid = process.child.id();
        process.command("stop").unwrap();
        assert!(matches!(
            process
                .replies
                .recv_timeout(Duration::from_secs(1))
                .unwrap(),
            Ok(Event::Stopped(Ok(_)))
        ));
        process.finished = true;
        assert!(process.shutdown(), "normal AU teardown was interrupted");
        assert!(process.child.wait().unwrap().success());
        assert_reaped(pid);
    }

    #[test]
    fn cancellation_requests_a_clean_stop_but_bounds_a_stuck_driver() {
        for (script, graceful) in [
            ("read -r command; test \"$command\" = stop; exit $?", true),
            (HUNG, false),
        ] {
            let mut command = ProcessCommand::new("/bin/sh");
            command.args(["-c", script]);
            let mut process = RecorderProcess::spawn(command).unwrap();
            let pid = process.child.id();
            let at = Instant::now();
            assert_eq!(process.shutdown(), graceful);
            assert!(at.elapsed() < Duration::from_secs(1));
            if graceful {
                assert!(process.child.wait().unwrap().success());
            }
            assert_reaped(pid);
        }
    }

    type WorkerHarness = (
        Arc<AtomicU64>,
        mpsc::Sender<Command>,
        mpsc::Receiver<Reply>,
        mpsc::Receiver<u32>,
    );
    fn worker(scripts: Vec<&'static str>, timeout: Duration) -> WorkerHarness {
        worker_mode(scripts, timeout, false)
    }
    fn worker_mode(scripts: Vec<&'static str>, timeout: Duration, reusable: bool) -> WorkerHarness {
        let active = Arc::new(AtomicU64::new(1));
        let (pids, children) = mpsc::channel();
        let mut scripts = scripts.into_iter();
        let (commands, replies) = spawn_worker(
            active.clone(),
            move || {
                let mut command = ProcessCommand::new("/bin/sh");
                command.args(["-c", scripts.next().expect("unexpected recorder spawn")]);
                let process = RecorderProcess::spawn(command)?;
                pids.send(process.child.id()).unwrap();
                Ok(process)
            },
            timeout,
            reusable,
        );
        (active, commands, replies, children)
    }

    const PREPARED: &str = r#"
printf '%s\n' '{"event":"prepared"}'
capturing=0
while IFS= read -r command; do
    case "$command" in
        start) test "$capturing" = 0 || exit 2; capturing=1; printf '%s\n' '{"event":"started","error":null}';;
        preview) test "$capturing" = 1 || exit 3; printf '%s\n' '{"event":"preview","samples":1,"error":null}'; printf '\000\000\000\077';;
        stop) test "$capturing" = 1 || exit 4; capturing=0; printf '%s\n' '{"event":"stopped","samples":1,"error":null}'; printf '\000\000\000\077';;
        quit) exit 0;;
        *) exit 5;;
    esac
done
"#;

    #[test]
    fn ambient_timeout_reaps_capture_and_allows_the_next_hold() {
        let (_, commands, replies, children) = worker_mode(
            vec![
                r#"
printf '%s\n' '{"event":"prepared"}'
IFS= read -r command
test "$command" = start-ambient || exit 2
printf '%s\n' '{"event":"started","error":null}' '{"event":"ambient_idle"}'
while IFS= read -r command; do :; done
"#,
                PREPARED,
            ],
            Duration::from_secs(1),
            true,
        );
        let ambient = children.recv_timeout(Duration::from_secs(2)).unwrap();
        commands.send(Command::StartAmbient(1)).unwrap();
        receive(&replies, 1, |event| matches!(event, Event::AmbientIdle));
        assert_reaped(ambient);
        commands.send(Command::Start(1)).unwrap();
        let hold = children.recv_timeout(Duration::from_secs(2)).unwrap();
        complete(&commands, &replies, 1);
        drop(commands);
        assert_reaped(hold);
    }

    #[test]
    fn prepared_recorder_is_idle_until_start_and_reuses_one_process_for_two_holds() {
        let (active, commands, replies, children) =
            worker_mode(vec![PREPARED], Duration::from_secs(1), true);
        let pid = children.recv_timeout(Duration::from_secs(2)).unwrap();
        receive(
            &replies,
            1,
            |event| matches!(event, Event::Stage(stage) if stage.contains("standby=ready")),
        );
        assert!(
            replies.recv_timeout(Duration::from_millis(100)).is_err(),
            "standby must not record or publish audio"
        );
        for id in 1..=2 {
            active.store(id, Ordering::SeqCst);
            commands.send(Command::Start(id)).unwrap();
            receive(&replies, id, |event| {
                matches!(event, Event::Started(Ok(())))
            });
            commands.send(Command::Preview(id)).unwrap();
            assert!(
                matches!(receive(&replies, id, |event| matches!(event, Event::Preview(_))), Event::Preview(Ok(samples)) if samples == [0.5])
            );
            commands.send(Command::Stop(id)).unwrap();
            assert!(
                matches!(receive(&replies, id, |event| matches!(event, Event::Stopped(_))), Event::Stopped(Ok(samples)) if samples == [0.5])
            );
        }
        assert!(
            children.try_recv().is_err(),
            "a healthy paused recorder must not reload"
        );
        drop(commands);
        assert_reaped(pid);
    }

    #[test]
    fn a_stalled_prepared_start_is_replaced_within_the_same_hold() {
        let (_, commands, replies, children) =
            worker_mode(vec![HUNG, PREPARED], Duration::from_millis(100), true);
        commands.send(Command::Start(1)).unwrap();
        let stalled = children.recv_timeout(Duration::from_secs(2)).unwrap();
        let recovered = children.recv_timeout(Duration::from_secs(2)).unwrap();
        receive(&replies, 1, |event| matches!(event, Event::Started(Ok(()))));
        assert_reaped(stalled);
        commands.send(Command::Stop(1)).unwrap();
        receive(&replies, 1, |event| matches!(event, Event::Stopped(Ok(_))));
        drop(commands);
        assert_reaped(recovered);
    }

    #[test]
    fn cancelling_a_reusable_capture_reaps_it_and_prepares_a_clean_recorder() {
        let (active, commands, replies, children) =
            worker_mode(vec![PREPARED, PREPARED], Duration::from_secs(1), true);
        commands.send(Command::Start(1)).unwrap();
        let cancelled = children.recv_timeout(Duration::from_secs(2)).unwrap();
        receive(&replies, 1, |event| matches!(event, Event::Started(Ok(()))));
        active.store(2, Ordering::SeqCst);
        let prepared = children.recv_timeout(Duration::from_secs(2)).unwrap();
        receive(
            &replies,
            2,
            |event| matches!(event, Event::Stage(stage) if stage.contains("standby=ready")),
        );
        assert_reaped(cancelled);
        commands.send(Command::Start(2)).unwrap();
        receive(&replies, 2, |event| matches!(event, Event::Started(Ok(()))));
        commands.send(Command::Stop(2)).unwrap();
        receive(&replies, 2, |event| matches!(event, Event::Stopped(Ok(_))));
        drop(commands);
        assert_reaped(prepared);
    }

    fn receive(
        replies: &mpsc::Receiver<Reply>,
        id: u64,
        predicate: impl Fn(&Event) -> bool,
    ) -> Event {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let reply = replies
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap();
            assert_eq!(
                reply.generation, id,
                "stale recorder event escaped cancellation"
            );
            if predicate(&reply.event) {
                return reply.event;
            }
            assert!(
                !matches!(reply.event, Event::Failed(_) | Event::Started(Err(_))),
                "unexpected recorder failure"
            );
        }
    }

    fn assert_reaped(pid: u32) {
        for _ in 0..100 {
            if !ProcessCommand::new("/bin/kill")
                .args(["-0", &pid.to_string()])
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success()
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("recorder {pid} is still alive or unreaped");
    }

    fn complete(commands: &mpsc::Sender<Command>, replies: &mpsc::Receiver<Reply>, id: u64) {
        receive(replies, id, |event| matches!(event, Event::Started(Ok(()))));
        commands.send(Command::Preview(id)).unwrap();
        let event = receive(replies, id, |event| matches!(event, Event::Preview(_)));
        assert!(matches!(event, Event::Preview(Ok(samples)) if samples == [0.5]));
        commands.send(Command::Stop(id)).unwrap();
        let event = receive(replies, id, |event| matches!(event, Event::Stopped(_)));
        assert!(matches!(event, Event::Stopped(Ok(samples)) if samples == [0.5]));
    }

    #[test]
    fn releasing_before_ready_preserves_the_take_and_generation() {
        let script = "printf '%s\\n' '{\"event\":\"stage\",\"stage\":\"starting input stream\"}'; read -r command; test \"$command\" = stop || exit 1; printf '%s\\n' '{\"event\":\"started\",\"error\":null}' '{\"event\":\"stopped\",\"samples\":4096,\"error\":null}'; head -c 16384 /dev/zero";
        let (active, commands, replies, children) = worker(vec![script], Duration::from_secs(1));
        commands.send(Command::Start(1)).unwrap();
        let pid = children.recv_timeout(Duration::from_secs(1)).unwrap();
        receive(&replies, 1, |event| matches!(event, Event::Stage(_)));
        assert!(stop_on_release(&mut None, &active, &commands).unwrap());
        assert_eq!(active.load(Ordering::SeqCst), 1);
        let result = receive(&replies, 1, |event| matches!(event, Event::Stopped(_)));
        assert!(matches!(result, Event::Stopped(Ok(samples)) if samples.len() == 4096));
        assert_reaped(pid);
    }

    #[test]
    fn releasing_a_modifier_tap_never_requests_a_microphone_stop() {
        let active = AtomicU64::new(1);
        let (commands, received) = mpsc::channel();
        let mut armed = Some((1, Instant::now() + Duration::from_millis(150)));
        assert!(!stop_on_release(&mut armed, &active, &commands).unwrap());
        assert_eq!(active.load(Ordering::SeqCst), 2);
        assert!(armed.is_none());
        assert!(received.try_recv().is_err());
    }

    #[test]
    fn queued_readiness_wins_over_an_expired_supervisor_timer() {
        let active = Arc::new(AtomicU64::new(1));
        let mut spawns = 0;
        let (commands, replies) = spawn_worker(
            active,
            move || {
                spawns += 1;
                assert_eq!(spawns, 1, "a queued ready reply was discarded and retried");
                let mut command = ProcessCommand::new("/bin/sh");
                command.args(["-c", WORKING]);
                let process = RecorderProcess::spawn(command)?;
                // Hold back the supervisor while the reader receives readiness.
                std::thread::sleep(Duration::from_millis(100));
                Ok(process)
            },
            Duration::ZERO,
            false,
        );
        commands.send(Command::Start(1)).unwrap();
        complete(&commands, &replies, 1);
    }

    #[test]
    fn hung_start_is_reaped_and_next_recording_works() {
        let (active, commands, replies, children) = worker(
            vec!["printf '%s\\n' '{\"event\":\"stage\",\"stage\":\"opening input\"}'; while IFS= read -r ignored; do :; done", HUNG, WORKING],
            Duration::from_millis(80),
        );
        commands.send(Command::Start(1)).unwrap();
        let hung = children.recv_timeout(Duration::from_secs(1)).unwrap();
        let retry = children.recv_timeout(Duration::from_secs(1)).unwrap();
        let error = receive(&replies, 1, |event| matches!(event, Event::Failed(_)));
        assert!(matches!(error, Event::Failed(message) if message.contains("startup stalled")));
        assert_reaped(hung);
        assert_reaped(retry);
        active.store(2, Ordering::SeqCst);
        commands.send(Command::Start(2)).unwrap();
        let recovered = children.recv_timeout(Duration::from_secs(1)).unwrap();
        complete(&commands, &replies, 2);
        assert!(
            !ProcessCommand::new("/bin/kill")
                .args(["-0", &recovered.to_string()])
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success(),
            "completed audio arrived before the stuck recorder was reaped"
        );
        assert_reaped(recovered); // child blocks during teardown after sending audio
    }

    #[test]
    fn stalled_start_recovers_automatically_within_the_same_hold() {
        let (_active, commands, replies, children) =
            worker(vec![HUNG, WORKING], Duration::from_millis(80));
        commands.send(Command::Start(1)).unwrap();
        let hung = children.recv_timeout(Duration::from_secs(1)).unwrap();
        let replacement = children.recv_timeout(Duration::from_secs(1)).unwrap();
        complete(&commands, &replies, 1);
        assert_reaped(hung);
        assert_reaped(replacement);
        assert!(
            children.try_recv().is_err(),
            "startup retried more than once"
        );
    }

    #[test]
    fn cancelling_hung_start_does_not_wait_for_driver_or_replay_old_gestures() {
        let (active, commands, replies, children) =
            worker(vec![HUNG, WORKING], Duration::from_secs(60));
        commands.send(Command::Start(1)).unwrap();
        let hung = children.recv_timeout(Duration::from_secs(1)).unwrap();
        active.store(22, Ordering::SeqCst);
        for id in 2..=22 {
            commands.send(Command::Start(id)).unwrap();
        }
        let recovered = children.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_reaped(hung);
        complete(&commands, &replies, 22);
        assert_reaped(recovered);
        assert!(children.try_recv().is_err());
    }

    #[test]
    fn recorder_crash_reports_failure_and_can_be_replaced() {
        let (active, commands, replies, children) = worker(
            vec![
                "printf '%s\\n' '{\"event\":\"started\",\"error\":null}'; exit 9",
                WORKING,
            ],
            Duration::from_secs(1),
        );
        commands.send(Command::Start(1)).unwrap();
        let crashed = children.recv_timeout(Duration::from_secs(1)).unwrap();
        receive(&replies, 1, |event| matches!(event, Event::Failed(_)));
        assert_reaped(crashed);
        active.store(2, Ordering::SeqCst);
        commands.send(Command::Start(2)).unwrap();
        let recovered = children.recv_timeout(Duration::from_secs(1)).unwrap();
        complete(&commands, &replies, 2);
        assert_reaped(recovered);
    }

    #[test]
    fn hung_stop_is_reaped_and_next_recording_works() {
        let (active, commands, replies, children) = worker(
            vec!["printf '%s\\n' '{\"event\":\"started\",\"error\":null}'; while read -r command; do :; done", WORKING], Duration::from_secs(1),
        );
        commands.send(Command::Start(1)).unwrap();
        let hung = children.recv_timeout(Duration::from_secs(1)).unwrap();
        receive(&replies, 1, |event| matches!(event, Event::Started(Ok(()))));
        commands.send(Command::Stop(1)).unwrap();
        let event = receive(&replies, 1, |event| matches!(event, Event::Failed(_)));
        assert!(matches!(event, Event::Failed(message) if message.contains("stop stalled")));
        assert_reaped(hung);
        active.store(2, Ordering::SeqCst);
        commands.send(Command::Start(2)).unwrap();
        let recovered = children.recv_timeout(Duration::from_secs(1)).unwrap();
        complete(&commands, &replies, 2);
        assert_reaped(recovered);
    }

    #[test]
    fn supervisor_shutdown_reaps_active_recording() {
        let (_active, commands, _replies, children) = worker(vec![HUNG], Duration::from_secs(60));
        commands.send(Command::Start(1)).unwrap();
        let pid = children.recv_timeout(Duration::from_secs(1)).unwrap();
        drop(commands);
        assert_reaped(pid);
    }

    #[test]
    fn native_rate_audio_is_resampled_and_bad_rates_are_rejected() {
        let pcm: Vec<f32> = (0..48000)
            .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 48000.0).sin() * 0.5)
            .collect();
        let mut bytes =
            b"{\"event\":\"stopped\",\"sample_rate\":48000,\"samples\":48000,\"error\":null}\n"
                .to_vec();
        bytes.extend(pcm.into_iter().flat_map(f32::to_le_bytes));
        let Event::Stopped(Ok(samples)) = read_event(&mut Cursor::new(bytes)).unwrap() else {
            panic!("native PCM not decoded")
        };
        assert_eq!(samples.len(), 16000);
        let rms = (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt();
        assert!((0.34..0.37).contains(&rms));
        for rate in [0, 7999, 192001, u32::MAX] {
            let header = format!(
                "{{\"event\":\"preview\",\"sample_rate\":{rate},\"samples\":0,\"error\":null}}\n"
            );
            assert!(read_event(&mut Cursor::new(header.as_bytes())).is_err());
        }
    }
    #[test]
    fn pcm_protocol_preserves_bytes_and_rejects_invalid_frames() {
        let samples = vec![0.0, -0.25, f32::from_bits(0x3f00000a)];
        let mut bytes = Vec::new();
        write_event(&mut bytes, Event::Preview(Ok(samples.clone()))).unwrap();
        write_event(&mut bytes, Event::Started(Ok(()))).unwrap();
        let mut input = Cursor::new(bytes);
        assert!(matches!(read_event(&mut input), Ok(Event::Preview(Ok(pcm))) if pcm == samples));
        assert!(matches!(read_event(&mut input), Ok(Event::Started(Ok(())))));
        for bad in [
            b"{\"event\":\"preview\",\"samples\":1920001,\"error\":null}\n".to_vec(),
            b"{\"event\":\"preview\",\"samples\":1,\"error\":null}\n".to_vec(),
            b"{\"event\":\"preview\",\"samples\":1,\"error\":\"bad\"}\n".to_vec(),
            vec![b'x'; 8194],
            b"not json\n".to_vec(),
        ] {
            assert!(read_event(&mut Cursor::new(bad)).is_err());
        }
        let mut invalid = b"{\"event\":\"stopped\",\"samples\":1,\"error\":null}\n".to_vec();
        invalid.extend(f32::NAN.to_le_bytes());
        assert!(read_event(&mut Cursor::new(invalid)).is_err());
    }
}
