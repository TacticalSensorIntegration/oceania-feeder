//! Keeps a service's programs running: starts them, writes what they print to a log each, starts
//! them again when they end, and replaces them when the settings change.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use crate::{
    feeder::{Cmd, Plan},
    log,
};

/// How long after a program ends it is started again.
pub const RESTART: Duration = Duration::from_secs(15);
const MAX_LOG: u64 = 2 * 1024 * 1024;
/// Full logs kept beside the current one.
const OLD_LOGS: usize = 3;
/// Longest line logged as one.
const MAX_LINE: u64 = 16 * 1024;

/// `<name>_rCURRENT.log`, set aside as `<name>_r<number>.log` when full: the names that older
/// versions used too, so that theirs are cleared away with ours.
pub struct LogFile {
    dir: PathBuf,
    name: String,
    max: u64,
    file: Option<(File, u64)>,
}

impl LogFile {
    pub fn new(dir: &Path, name: &str, max: u64) -> LogFile {
        LogFile {
            dir: dir.to_owned(),
            name: name.to_owned(),
            max,
            file: None,
        }
    }

    /// Adds a line, with the time and without any token. A log that can't be written stops nothing.
    pub fn line(&mut self, text: &str) {
        let _ = self.write(&format!("{} {}\n", log::utc_now(), log::redact(text)));
    }

    fn write(&mut self, line: &str) -> io::Result<()> {
        let current = self.dir.join(format!("{}_rCURRENT.log", self.name));
        if self
            .file
            .as_ref()
            .is_some_and(|(_, size)| *size >= self.max)
        {
            self.file = None; // closed, so that it can be renamed
            self.set_aside(&current)?;
        }
        if self.file.is_none() {
            let f = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&current)?;
            let size = f.metadata()?.len();
            self.file = Some((f, size));
        }
        if let Some((f, size)) = &mut self.file {
            f.write_all(line.as_bytes())?;
            *size += line.len() as u64;
        }
        Ok(())
    }

    fn set_aside(&self, current: &Path) -> io::Result<()> {
        let mut old: Vec<(u64, PathBuf)> = fs::read_dir(&self.dir)?
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let n = name
                    .strip_prefix(&self.name)?
                    .strip_prefix("_r")?
                    .strip_suffix(".log")?;
                Some((n.parse().ok()?, e.path()))
            })
            .collect();
        old.sort();
        let next = old.last().map_or(0, |(n, _)| n + 1);
        let to = self.dir.join(format!("{}_r{next:05}.log", self.name));
        fs::rename(current, &to)?;
        old.push((next, to));
        for (_, p) in old.iter().rev().skip(OLD_LOGS) {
            let _ = fs::remove_file(p);
        }
        Ok(())
    }
}

type Log = Arc<Mutex<LogFile>>;

fn say(log: &Log, text: &str) {
    log.lock().unwrap_or_else(|e| e.into_inner()).line(text);
}

struct Part {
    name: &'static str,
    log: Log,
    child: Option<Child>,
    /// What is being done.
    plan: Option<Plan>,
    /// What the settings said last time, when that was something else.
    next: Option<Plan>,
    /// Not started again before this.
    wait: Option<Instant>,
}

impl Part {
    fn kill(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    /// Takes up a changed plan, once it has been the same twice: a settings file may have been read
    /// while it was being written.
    fn update(&mut self, plan: &Plan) {
        if self.plan.as_ref() == Some(plan) {
            self.next = None;
            return;
        }
        if self.plan.is_some() && self.next.as_ref() != Some(plan) {
            self.next = Some(plan.clone());
            return;
        }
        if self.child.is_some() {
            say(&self.log, "the settings changed: stopping");
        }
        self.kill();
        self.next = None;
        self.wait = None;
        self.plan = Some(plan.clone());
        match plan {
            Plan::Run { note, .. } => {
                if let Some(n) = note {
                    say(&self.log, n);
                }
            }
            Plan::Off(why) => say(&self.log, &format!("not starting: {why}")),
            Plan::Bad(why) => say(&self.log, &format!("can't start: {why}")),
        }
    }

    /// Notices a program that ended, and starts one that should run.
    fn keep(&mut self, dir: &Path, restart: Duration) {
        if let Some(c) = &mut self.child {
            let ended = match c.try_wait() {
                Ok(None) => return,
                Ok(Some(status)) => format!("ended ({status})"),
                Err(e) => format!("lost ({e})"),
            };
            self.kill();
            self.wait = Some(Instant::now() + restart);
            say(
                &self.log,
                &format!("{ended}; starting again in {restart:?}"),
            );
        }
        let Some(Plan::Run { cmd, .. }) = &self.plan else {
            return;
        };
        if self.wait.is_some_and(|at| Instant::now() < at) {
            return;
        }
        say(&self.log, &format!("starting: {cmd}"));
        match start(cmd, dir, &self.log) {
            Ok(c) => self.child = Some(c),
            Err(e) => {
                self.wait = Some(Instant::now() + restart);
                say(
                    &self.log,
                    &format!("can't start: {e}; trying again in {restart:?}"),
                );
            }
        }
    }
}

fn start(cmd: &Cmd, dir: &Path, log: &Log) -> io::Result<Child> {
    let mut c = Command::new(&cmd.program);
    c.args(&cmd.args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = c.spawn()?;
    if let Some(o) = child.stdout.take() {
        copy_lines(o, log.clone());
    }
    if let Some(e) = child.stderr.take() {
        copy_lines(e, log.clone());
    }
    Ok(child)
}

/// Logs what a program prints, on a thread that ends with it.
fn copy_lines(from: impl Read + Send + 'static, log: Log) {
    std::thread::spawn(move || {
        let mut from = BufReader::new(from);
        let mut line = Vec::new();
        loop {
            line.clear();
            match from.by_ref().take(MAX_LINE).read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => return,
                Ok(_) => {
                    let text = String::from_utf8_lossy(&line);
                    let text = text.trim_end();
                    if !text.is_empty() {
                        say(&log, text);
                    }
                }
            }
        }
    });
}

pub struct Supervisor {
    dir: PathBuf,
    logs: PathBuf,
    restart: Duration,
    parts: Vec<Part>,
}

impl Supervisor {
    /// Runs programs in the folder `dir` and keeps their logs in `logs`.
    pub fn new(dir: PathBuf, logs: PathBuf, restart: Duration) -> Supervisor {
        Supervisor {
            dir,
            logs,
            restart,
            parts: vec![],
        }
    }

    /// Brings what runs in line with the plans. Called every second or so.
    pub fn tick(&mut self, plans: &[(&'static str, Plan)]) {
        // All that is to stop stops first: another part may want the dongle or port it had.
        for (name, plan) in plans {
            let i = match self.parts.iter().position(|p| p.name == *name) {
                Some(i) => i,
                None => {
                    self.parts.push(Part {
                        name,
                        log: Arc::new(Mutex::new(LogFile::new(&self.logs, name, MAX_LOG))),
                        child: None,
                        plan: None,
                        next: None,
                        wait: None,
                    });
                    self.parts.len() - 1
                }
            };
            self.parts[i].update(plan);
        }
        for p in &mut self.parts {
            p.keep(&self.dir, self.restart);
        }
    }

    /// How many programs were running at the last look.
    pub fn running(&self) -> usize {
        self.parts.iter().filter(|p| p.child.is_some()).count()
    }

    /// Ends them all.
    pub fn stop(&mut self) {
        for p in &mut self.parts {
            if p.child.is_some() {
                say(&p.log, "stopping with the service");
            }
            p.kill();
        }
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        self.stop();
    }
}
