//! The live source's plumbing on a scripted reader, the device rule, the
//! `pw-dump` runner on stand-in programs, and (macOS) one real read of
//! Core Audio. Nothing waits on a timer: the tests wait for the reader's
//! own reports.

use std::sync::mpsc;
use std::time::Duration;

use deckpilot_calls::os_signals::{Platform, SignalSource, SourceError};
use deckpilot_calls::provider::Tri;

use super::*;

/// Long enough for a loaded CI machine; the tests end as soon as the
/// event they wait for comes.
const PATIENCE: Duration = Duration::from_secs(20);

#[test]
fn devices_say_yes_only_for_a_running_input_only_device() {
    let device = |has_output, running| InputDevice {
        has_output,
        running,
    };
    assert_eq!(from_devices(&[]), Tri::Known(false));
    assert_eq!(
        from_devices(&[
            device(false, Tri::Known(false)),
            device(true, Tri::Known(false))
        ]),
        Tri::Known(false)
    );
    assert_eq!(
        from_devices(&[device(false, Tri::Known(true))]),
        Tri::Known(true)
    );
    // A headset that plays music is "running": not a recording.
    assert_eq!(
        from_devices(&[device(true, Tri::Known(true))]),
        Tri::Unknown
    );
    // An unreadable device is never a guessed no.
    assert_eq!(from_devices(&[device(false, Tri::Unknown)]), Tri::Unknown);
    // An input-only device that records wins over the unknowns.
    assert_eq!(
        from_devices(&[
            device(true, Tri::Known(true)),
            device(false, Tri::Known(true))
        ]),
        Tri::Known(true)
    );
}

#[test]
fn an_unreadable_process_makes_it_unknown_unless_another_records() {
    let (yes, no, unknown) = (Tri::Known(true), Tri::Known(false), Tri::Unknown);
    assert_eq!(any_recording([]), no);
    assert_eq!(any_recording([no, no]), no);
    assert_eq!(any_recording([no, unknown]), unknown);
    assert_eq!(any_recording([unknown, yes]), yes);
}

/// A source whose reader answers in use, free, in use, … and reports
/// each read before answering it.
///
/// Its clock stands still, so no sample ever ages: what it answers does
/// not depend on how long the test or the reader thread were descheduled
/// (ageing is tested on explicit instants in `an_old_sample_is_no_sample`).
fn alternating() -> (LiveSource, mpsc::Receiver<u32>) {
    let (read, reads) = mpsc::channel();
    let mut count = 0_u32;
    let still = std::time::Instant::now();
    let source = LiveSource::spawn_timed(
        Platform::MacOs,
        Duration::from_millis(10),
        std::sync::Arc::new(move || still),
        move || {
            count += 1;
            let _ = read.send(count);
            Ok(microphone(Tri::Known(count % 2 == 1)))
        },
    )
    .unwrap();
    (source, reads)
}

#[test]
fn the_first_sample_is_there_at_once_and_later_ones_replace_it() {
    let (mut source, reads) = alternating();
    assert_eq!(
        reads.recv_timeout(PATIENCE),
        Ok(1),
        "read before spawn returns"
    );
    assert_eq!(source.platform(), Platform::MacOs);
    // Read 2 is stored before read 3 starts: once read 3 is reported,
    // what the source answers is read 2 or a later one.
    assert_eq!(reads.recv_timeout(PATIENCE), Ok(2));
    assert_eq!(reads.recv_timeout(PATIENCE), Ok(3));
    let sample = source.sample(deckpilot_calls::Instant::ZERO).unwrap();
    assert_ne!(sample.microphone_in_use, Tri::Unknown);
    assert!(sample.captures.is_empty(), "no app is named");
}

#[test]
fn an_old_sample_is_no_sample() {
    let source = LiveSource::spawn(Platform::Linux, Duration::from_secs(3600), || {
        Ok(microphone(Tri::Known(true)))
    })
    .unwrap();
    let now = std::time::Instant::now();
    assert!(source.sample_at(now).is_ok());
    let late = now + Duration::from_secs(3600) * STALE_PERIODS + Duration::from_secs(1);
    assert_eq!(
        source.sample_at(late),
        Err(SourceError(FailureCode::new("source-stale")))
    );
}

#[test]
fn a_failing_read_is_passed_on() {
    let mut source = LiveSource::spawn(Platform::MacOs, Duration::from_secs(3600), || {
        Err(SourceError(FailureCode::new("core-audio-unavailable")))
    })
    .unwrap();
    assert_eq!(
        source.sample(deckpilot_calls::Instant::ZERO),
        Err(SourceError(FailureCode::new("core-audio-unavailable")))
    );
}

#[test]
fn dropping_the_source_ends_its_thread() {
    let (source, reads) = alternating();
    assert_eq!(reads.recv_timeout(PATIENCE), Ok(1));
    drop(source);
    // The reader (and the sender it holds) goes with the thread.
    loop {
        match reads.recv_timeout(PATIENCE) {
            Ok(_) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => panic!("the thread did not end"),
        }
    }
}

#[cfg(unix)]
mod pw_dump {
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    const FIXTURE: &str =
        include_str!("../../deckpilot-calls/src/os_signals/fixtures/pw-dump-browser-call.json");

    /// A stand-in `pw-dump`: a script with `body`, at a path of its own,
    /// returned once it can be executed.
    ///
    /// On Linux a script just written cannot be executed (`ETXTBSY`) while
    /// some process still holds it open for writing: a child another test
    /// thread forked while the file was open inherits that descriptor until
    /// its own `exec`. So the script is run with `DECKPILOT_PW_DUMP_PROBE`
    /// set, which makes it exit before its body, until that works: once no one
    /// holds it open for writing, no one can again (the descriptor is
    /// closed here, so later forks never get it), and every later run,
    /// the one under test included, gets past `exec`.
    fn program(dir: &tempfile::TempDir, body: &str) -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = dir
            .path()
            .join(format!("pw-dump-{}", NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::write(
            &path,
            format!("#!/bin/sh\n[ -n \"$DECKPILOT_PW_DUMP_PROBE\" ] && exit 0\n{body}\n"),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let deadline = std::time::Instant::now() + PATIENCE;
        loop {
            match Command::new(&path)
                .env("DECKPILOT_PW_DUMP_PROBE", "1")
                .status()
            {
                Ok(status) => {
                    assert!(status.success(), "the probe of {} failed", path.display());
                    return path;
                }
                Err(error)
                    if error.kind() == std::io::ErrorKind::ExecutableFileBusy
                        && std::time::Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(error) => panic!("{} cannot be executed: {error}", path.display()),
            }
        }
    }

    fn code(result: Result<deckpilot_calls::os_signals::Signals, SourceError>) -> String {
        result.unwrap_err().0.as_str().to_owned()
    }

    #[test]
    fn a_running_capture_stream_is_a_recording_and_nothing_else_leaves() {
        let dir = tempfile::tempdir().unwrap();
        let fixture = dir.path().join("dump.json");
        std::fs::write(&fixture, FIXTURE).unwrap();
        let path = program(&dir, &format!("cat '{}'", fixture.display()));
        let signals = pipewire::sample(&path, PATIENCE).unwrap();
        assert_eq!(signals.microphone_in_use, Tri::Known(true));
        assert!(signals.captures.is_empty() && signals.cameras.is_empty());
        let idle = program(&dir, "echo '[]'");
        assert_eq!(
            pipewire::sample(&idle, PATIENCE).unwrap().microphone_in_use,
            Tri::Known(false)
        );
    }

    #[test]
    fn a_missing_failing_hanging_or_garbled_pw_dump_is_never_free() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            code(pipewire::sample(&dir.path().join("absent"), PATIENCE)),
            "pw-dump-unavailable"
        );
        assert_eq!(
            code(pipewire::sample(
                &program(&dir, "echo '[]'; exit 3"),
                PATIENCE
            )),
            "pw-dump-failed"
        );
        assert_eq!(
            code(pipewire::sample(
                &program(&dir, "echo 'not json'"),
                PATIENCE
            )),
            "pw-dump-invalid"
        );
        assert_eq!(
            code(pipewire::sample(
                &program(&dir, "exec sleep 600"),
                Duration::from_millis(200)
            )),
            "pw-dump-timeout"
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
fn core_audio_answers_without_a_prompt() {
    // A real read: some answer (in use or not, or unknown from a device
    // that both plays and records), and never an app's name.
    let signals = macos::sample_microphone().expect("Core Audio answers");
    assert_eq!(signals.captures, []);
}
