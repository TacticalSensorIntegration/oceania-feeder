//! The binary itself: version, status output, and `run` staying up.

use std::{
    process::{Command, Stdio},
    time::Duration,
};

const BIN: &str = env!("CARGO_BIN_EXE_oceania-feeder");

#[test]
fn version() {
    let out = Command::new(BIN).arg("--version").output().unwrap();
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        concat!("oceania-feeder ", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn status_without_a_status_file_says_so_plainly() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("feeder.toml");
    let out = Command::new(BIN)
        .args(["status", "--config"])
        .arg(&cfg)
        .arg("--state-dir")
        .arg(dir.path().join("state"))
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("not running") && err.contains("oceania-feeder link"),
        "{err}"
    );
}

/// Linking takes no password: it is done with a code on the website.
#[test]
fn link_has_no_password_options() {
    let dir = tempfile::tempdir().unwrap();
    for flag in [
        "--new-account",
        "--sign-in",
        "--username=alice",
        "--email=a@example.com",
        "--password-stdin",
        "--totp=123456",
        "--recovery-code=abcd",
    ] {
        let out = Command::new(BIN)
            .args(["link", flag, "--server", "localhost:9", "--config"])
            .arg(dir.path().join("feeder.toml"))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(!out.status.success(), "{flag} accepted");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("unexpected argument"), "{flag}: {err}");
    }
    let out = Command::new(BIN).args(["link", "--help"]).output().unwrap();
    let help = String::from_utf8_lossy(&out.stdout);
    assert!(
        help.contains("--replace") && !help.contains("password"),
        "{help}"
    );
}

/// `run` with a broken settings file and nothing listening keeps running and writes a status
/// that `status` prints in plain words.
#[test]
fn run_stays_up_and_status_reads_it() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("feeder.toml");
    std::fs::write(&cfg, "token = adsbfeed_unquotedSECRET\nbeast_port = 0\n").unwrap();
    let state = dir.path().join("state");
    let mut child = Command::new(BIN)
        .args(["run", "--config"])
        .arg(&cfg)
        .arg("--state-dir")
        .arg(&state)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(2500));
    assert!(child.try_wait().unwrap().is_none(), "run exited");
    let out = Command::new(BIN)
        .args(["status", "--state-dir"])
        .arg(&state)
        .output()
        .unwrap();
    child.kill().unwrap();
    // The status lives in the state directory, private to the service and its group.
    assert!(!dir.path().join("status.json").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(state.join("status.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o640);
    }
    let log = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&log.stderr);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("line 1"), "settings problem shown: {text}");
    assert!(text.contains("Beast:") && text.contains("MLAT:"), "{text}");
    for t in [&*text, &*stderr] {
        assert!(!t.contains("unquotedSECRET"), "{t}");
    }
}

#[cfg(unix)]
#[test]
fn status_without_permission_says_how() {
    use std::os::unix::fs::PermissionsExt;
    let uid = String::from_utf8(Command::new("id").arg("-u").output().unwrap().stdout).unwrap();
    if uid.trim() == "0" {
        return; // root reads anything
    }
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    std::fs::create_dir(&state).unwrap();
    std::fs::write(state.join("status.json"), "{}").unwrap();
    std::fs::set_permissions(
        state.join("status.json"),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    let out = Command::new(BIN)
        .args(["status", "--config"])
        .arg(dir.path().join("feeder.toml"))
        .arg("--state-dir")
        .arg(&state)
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(
        err.contains("run it with sudo, or add yourself to the service's group"),
        "{err}"
    );
}
