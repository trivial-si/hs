//! Play a short completion chime using the local audio system.
use std::{
    io::{Seek, Write},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const CHIME: &[u8] = include_bytes!("phase-complete.wav");
const PLAYBACK_TIMEOUT: Duration = Duration::from_millis(2500);

#[cfg(all(unix, not(target_os = "macos")))]
const PLAYERS: &[(&str, &[&str])] = &[
    ("paplay", &[]),
    ("pw-play", &["-"]),
    ("aplay", &["-q"]),
    ("play", &["-q", "-t", "wav", "-"]),
];

#[cfg(target_os = "macos")]
const PLAYERS: &[(&str, &[&str])] = &[("afplay", &["/dev/stdin"])];

#[cfg(windows)]
const PLAYERS: &[(&str, &[&str])] = &[(
    "powershell.exe",
    &[
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "$ErrorActionPreference='Stop'; ([System.Media.SoundPlayer]::new([Console]::OpenStandardInput())).PlaySync()",
    ],
)];

#[cfg(not(any(unix, windows)))]
const PLAYERS: &[(&str, &[&str])] = &[];

/// Returns true when a player reports success. Otherwise the caller may emit
/// the terminal bell. The caller owns terminal detection and sound preferences.
pub(super) fn ring() -> bool {
    let players = PLAYERS.iter().map(|(program, args)| {
        let mut command = Command::new(program);
        command.args(*args);
        command
    });
    play(players, PLAYBACK_TIMEOUT)
}

/// Send an optional desktop notification (Linux `notify-send` / macOS `osascript`).
/// Returns true if a desktop notifier succeeded; failures stay silent.
pub(super) fn desktop(title: &str, body: &str) -> bool {
    if std::env::var_os("HS_NO_NOTIFY").is_some_and(|v| !v.is_empty() && v != "0") {
        return false;
    }
    let Some(command) = desktop_command(title, body) else {
        return false;
    };
    run_bounded(command, PLAYBACK_TIMEOUT)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn desktop_command(title: &str, body: &str) -> Option<Command> {
    let mut command = Command::new("notify-send");
    command.args(["-a", "hs", "--", title, body]);
    Some(command)
}

#[cfg(target_os = "macos")]
fn desktop_command(title: &str, body: &str) -> Option<Command> {
    let mut command = Command::new("osascript");
    command.args([
        "-e",
        "on run argv",
        "-e",
        "display notification (item 2 of argv) with title (item 1 of argv)",
        "-e",
        "end run",
        "--",
        title,
        body,
    ]);
    Some(command)
}

#[cfg(not(unix))]
fn desktop_command(_title: &str, _body: &str) -> Option<Command> {
    None
}

fn run_bounded(mut command: Command, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    let Ok(mut child) = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < deadline => {
                thread::sleep(
                    deadline
                        .saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(20)),
                );
            }
            _ => {
                if child.kill().is_ok() {
                    let _ = child.wait();
                }
                return false;
            }
        }
    }
}

fn play(players: impl IntoIterator<Item = Command>, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    // AudioFile on macOS and some WAV readers need seekable input. An anonymous
    // file also lets the OS reclaim the sound if the watcher is interrupted.
    let Ok(mut sound) = tempfile::tempfile() else {
        return false;
    };
    if sound.write_all(CHIME).is_err() {
        return false;
    }
    for mut command in players {
        if Instant::now() >= deadline {
            break;
        }
        let Ok(input) = sound.rewind().and_then(|_| sound.try_clone()) else {
            return false;
        };
        let Ok(mut child) = command
            .stdin(input)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            continue;
        };
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return true,
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => {
                    thread::sleep(
                        deadline
                            .saturating_duration_since(Instant::now())
                            .min(Duration::from_millis(20)),
                    );
                }
                _ => {
                    if child.kill().is_ok() {
                        let _ = child.wait();
                    }
                    return false;
                }
            }
        }
    }
    false
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt, path::Path};

    fn script(dir: &Path, name: &str, body: &str) {
        let path = dir.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn mock_player(dir: &Path, name: &str) -> Command {
        let mut command = Command::new(name);
        command.env("PATH", dir).current_dir(dir);
        command
    }

    #[test]
    fn unavailable_and_failed_players_fall_through_with_fresh_wav_input() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        script(dir, "reject", "/bin/cat > first.wav; exit 1");
        script(dir, "accept", "/bin/cat > second.wav");
        script(dir, "unexpected", ": > should-not-run");
        let players =
            ["absent", "reject", "accept", "unexpected"].map(|name| mock_player(dir, name));
        assert!(play(players, Duration::from_secs(2)));
        assert_eq!(fs::read(dir.join("first.wav")).unwrap(), CHIME);
        assert_eq!(fs::read(dir.join("second.wav")).unwrap(), CHIME);
        assert!(!dir.join("should-not-run").exists());
        assert!(!play([mock_player(dir, "absent")], Duration::from_secs(1)));
    }

    #[test]
    fn a_stalled_player_is_stopped_and_reaped_before_bell_fallback() {
        let dir = tempfile::tempdir().unwrap();
        script(dir.path(), "stalled", "echo $$ > pid; exec /bin/sleep 30");
        let start = Instant::now();
        assert!(!play(
            [mock_player(dir.path(), "stalled")],
            Duration::from_millis(400)
        ));
        assert!(start.elapsed() < Duration::from_secs(4));
        #[cfg(target_os = "linux")]
        {
            let pid = fs::read_to_string(dir.path().join("pid")).unwrap();
            assert!(!Path::new("/proc").join(pid.trim()).exists());
        }
    }

    #[test]
    fn bounded_desktop_notifier_captures_args_and_handles_missing_binary() {
        let dir = tempfile::tempdir().unwrap();
        script(
            dir.path(),
            "notify-send",
            "printf '%s\\n' \"$@\" > args.txt",
        );
        let mut cmd = mock_player(dir.path(), "notify-send");
        cmd.args(["-a", "hs", "--", "Focus complete", "Time for a break."]);
        assert!(run_bounded(cmd, Duration::from_secs(2)));
        let args = fs::read_to_string(dir.path().join("args.txt")).unwrap();
        assert!(args.contains("Focus complete"));
        assert!(args.contains("Time for a break."));
        assert!(!run_bounded(
            mock_player(dir.path(), "no-such-notifier"),
            Duration::from_secs(1)
        ));
    }
}
