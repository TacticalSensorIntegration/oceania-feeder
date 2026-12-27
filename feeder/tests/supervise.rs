//! The programs a service keeps running, with `sh` in their place.
#![cfg(unix)]

use std::{
    fs,
    path::PathBuf,
    time::{Duration, Instant},
};

use oceania_feeder::{
    feeder::{Cmd, Plan},
    supervise::{LogFile, Supervisor},
};
use tempfile::TempDir;

const SOON: Duration = Duration::from_millis(300);

fn sh(script: &str) -> Plan {
    Plan::Run {
        cmd: Cmd {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
        },
        note: None,
    }
}

struct T {
    dir: TempDir,
    s: Supervisor,
}

impl T {
    fn new() -> T {
        let dir = TempDir::new().unwrap();
        let s = Supervisor::new(dir.path().to_owned(), dir.path().to_owned(), SOON);
        T { dir, s }
    }
    fn log(&self, name: &str) -> String {
        fs::read_to_string(self.dir.path().join(format!("{name}_rCURRENT.log"))).unwrap_or_default()
    }
    /// Lines a part's program printed that are just this (the log also has its command line).
    fn printed(&self, name: &str, line: &str) -> usize {
        let end = format!("Z {line}");
        self.log(name).lines().filter(|l| l.ends_with(&end)).count()
    }
    fn count(&self, word: &str) -> usize {
        self.log("a").matches(word).count()
    }
    /// Ticks with this plan for part `a` until `done`, for at most 5 s.
    #[track_caller]
    fn until(&mut self, plan: &Plan, done: impl Fn(&T) -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while !done(self) {
            assert!(Instant::now() < end, "not in time; log: {}", self.log("a"));
            self.s.tick(&[("a", plan.clone())]);
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    fn alive(&self) -> usize {
        self.s.running()
    }
    /// Ticks with these plans for parts `a` and `b` until `a` has the dongle, for at most 5 s.
    #[track_caller]
    fn until_a_got_it(&mut self, a: &Plan, b: &Plan) {
        let end = Instant::now() + Duration::from_secs(5);
        while self.printed("a", "got") == 0 {
            assert!(Instant::now() < end, "{}", self.log("a"));
            self.s.tick(&[("a", a.clone()), ("b", b.clone())]);
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn output_goes_to_the_parts_log_without_any_token() {
    let mut t = T::new();
    let p = sh("echo out yes; echo err adsbfeed_secretsecret >&2; sleep 60");
    t.until(&p, |t| {
        t.log("a").contains("out yes") && t.log("a").contains("err adsbfeed_[hidden]")
    });
    assert_eq!(t.alive(), 1);
}

#[test]
fn a_program_that_ends_is_started_again_after_a_while() {
    let mut t = T::new();
    let p = sh("echo hello; exit 3");
    t.until(&p, |t| t.count("exit status: 3") == 1);
    let first = Instant::now();
    t.until(&p, |t| t.printed("a", "hello") == 2);
    assert!(
        first.elapsed() >= SOON - Duration::from_millis(50),
        "{:?}",
        first.elapsed()
    );
}

#[test]
fn a_program_that_cannot_start_is_tried_again() {
    let mut t = T::new();
    let p = Plan::Run {
        cmd: Cmd {
            program: "/nonexistent/x".into(),
            args: vec![],
        },
        note: None,
    };
    t.until(&p, |t| t.count("can't start") == 2);
}

#[test]
fn changed_settings_replace_the_program_once_they_are_settled() {
    let mut t = T::new();
    let (one, two) = (sh("echo one; sleep 60"), sh("echo two; sleep 60"));
    t.until(&one, |t| t.printed("a", "one") == 1);
    // Seen once only (a settings file read while it was being written): nothing happens.
    t.s.tick(&[("a", Plan::Bad("half a file".into()))]);
    t.s.tick(&[("a", one.clone())]);
    t.s.tick(&[("a", Plan::Bad("half a file".into()))]);
    t.s.tick(&[("a", one.clone())]);
    assert_eq!((t.alive(), t.count("half a file")), (1, 0));
    t.until(&two, |t| t.printed("a", "two") == 1);
    assert_eq!(t.alive(), 1);
    assert_eq!(t.printed("a", "one"), 1);
}

#[test]
fn off_stops_it_and_says_why_once() {
    let mut t = T::new();
    t.until(&sh("sleep 60"), |t| t.alive() == 1);
    let off = Plan::Off("nothing to do".into());
    t.until(&off, |t| t.alive() == 0 && t.count("nothing to do") == 1);
    for _ in 0..20 {
        t.s.tick(&[("a", off.clone())]);
    }
    assert_eq!(t.count("nothing to do"), 1);
}

#[test]
fn a_receiver_that_changes_jobs_is_let_go_before_it_is_taken() {
    // Part `a` is started before `b`; `a` now wants what `b` still has.
    let mut t = T::new();
    let lock = t.dir.path().join("dongle");
    let hold = |p: &PathBuf| {
        let p = p.display();
        sh(&format!(
            "exec 9>'{p}'; flock -n 9 && echo got || echo busy; exec sleep 60"
        ))
    };
    let idle = Plan::Off("idle".into());
    let end = Instant::now() + Duration::from_secs(5);
    while t.printed("b", "got") == 0 {
        assert!(Instant::now() < end);
        t.s.tick(&[("a", idle.clone()), ("b", hold(&lock))]);
        std::thread::sleep(Duration::from_millis(10));
    }
    t.until_a_got_it(&hold(&lock), &idle);
    assert!(t.printed("a", "busy") == 0, "{}", t.log("a"));
}

#[test]
fn stopping_ends_everything() {
    let mut t = T::new();
    t.until(&sh("echo up; sleep 60"), |t| t.printed("a", "up") == 1);
    t.s.stop();
    assert_eq!(t.alive(), 0);
}

#[test]
fn logs_are_kept_small() {
    let dir = TempDir::new().unwrap();
    // One left by an older version's wrapper.
    fs::write(dir.path().join("a_r00007.log"), "old").unwrap();
    fs::write(dir.path().join("b_r00001.log"), "another part's").unwrap();
    let mut l = LogFile::new(dir.path(), "a", 100);
    for i in 0..60 {
        l.line(&format!("line {i}"));
    }
    let mut names: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names.len(), 5, "{names:?}"); // the current one, three before it, and b's
    assert!(
        names.contains(&"b_r00001.log".to_owned()) && !names.contains(&"a_r00007.log".to_owned())
    );
    let now = fs::read_to_string(dir.path().join("a_rCURRENT.log")).unwrap();
    assert!(now.contains("line 59") && now.len() < 200);
}
