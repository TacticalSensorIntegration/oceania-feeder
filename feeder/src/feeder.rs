//! What the two Windows services run, worked out from the settings files.
//!
//! - [`Role::Feeder`] (service `OceaniaFeeder`, as LocalService): readsb, MLAT, a serial receiver
//!   for aircraft and AIS-catcher. None of them can read the feeder's token.
//! - [`Role::Helper`] (service `OceaniaFeederHelper`, as LocalSystem): the parts of oceania-feeder that need
//!   the token.
//!
//! The files, in `%ProgramData%\Oceania Feeder`:
//! - `feeder.ini`: the settings; only administrators can change it.
//! - `position.ini`: any user can change it, so only `lat`, `lon` and `alt` are read from it.
//! - `state\link.ini`: whether this PC is linked, kept by oceania-feeder; never the token.
//! - `helper\`: the token; SYSTEM and Administrators only, made and closed by the installer.
//!
//! Every value is checked before it goes into an argument, and a refused one is never repeated in the
//! reason, which goes to a log every user can read.

use std::{
    collections::HashMap,
    fmt,
    io::Read,
    path::{Path, PathBuf},
};

/// Longest settings file read.
const MAX_FILE: u64 = 64 * 1024;
/// Where the parts meet on 127.0.0.1.
const BEAST_OUT: &str = "30005";
const SERIAL_AIRCRAFT: &str = "30106";
const AIS_SENTENCES: &str = "30162";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Feeder,
    Helper,
}

/// The program folder and the data folder.
#[derive(Clone, Debug)]
pub struct Paths {
    pub app: PathBuf,
    pub data: PathBuf,
}

impl Paths {
    /// The folder this program is in, and `Oceania Feeder` in `%ProgramData%`.
    pub fn installed() -> std::io::Result<Paths> {
        let exe = std::env::current_exe()?;
        let base = std::env::var_os("ProgramData").unwrap_or_else(|| "C:\\ProgramData".into());
        Ok(Paths {
            app: exe.parent().unwrap_or(Path::new(".")).to_owned(),
            data: PathBuf::from(base).join("Oceania Feeder"),
        })
    }
    pub fn logs(&self) -> PathBuf {
        self.data.join("logs")
    }
}

/// A program and its arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cmd {
    pub program: PathBuf,
    pub args: Vec<String>,
}

impl fmt::Display for Cmd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "\"{}\"", self.program.display())?;
        for a in &self.args {
            if a.contains([' ', '\\']) {
                write!(f, " \"{a}\"")?;
            } else {
                write!(f, " {a}")?;
            }
        }
        Ok(())
    }
}

/// What to do about one part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    /// Keep this running. `note` is for its log.
    Run { cmd: Cmd, note: Option<String> },
    /// Not wanted, and why.
    Off(String),
    /// The settings can't be used, and why.
    Bad(String),
}

/// The parts of a service, by the names of their logs.
pub fn plans(role: Role, p: &Paths) -> Vec<(&'static str, Plan)> {
    let s = Settings::read(p);
    let made = match role {
        Role::Feeder => vec![
            ("feeder", s.readsb(p)),
            ("mlat", s.mlat(p)),
            ("aircraft", s.aircraft(p)),
            ("aisradio", s.ais_radio(p)),
        ],
        Role::Helper => {
            // oceania-feeder would make the folder readable by every user.
            if !p.data.join("helper").is_dir() {
                let why = "the folder for this PC's link is missing. Install the feeder again.";
                return ["helper", "ais", "rid", "drones"]
                    .map(|n| (n, Plan::Bad(why.into())))
                    .into();
            }
            vec![
                ("helper", Ok(helper(p))),
                ("ais", s.ais(p)),
                ("rid", s.rid(p)),
                ("drones", s.drones(p)),
            ]
        }
    };
    made.into_iter()
        .map(|(n, r)| (n, r.unwrap_or_else(|not| not)))
        .collect()
}

/// `Err` holds the plan when there is nothing to run.
type Planned = Result<Plan, Plan>;

fn off<T>(why: &str) -> Result<T, Plan> {
    Err(Plan::Off(why.into()))
}

fn bad<T>(why: impl Into<String>) -> Result<T, Plan> {
    Err(Plan::Bad(why.into()))
}

fn run(program: PathBuf, args: Vec<String>) -> Plan {
    Plan::Run {
        cmd: Cmd { program, args },
        note: None,
    }
}

fn words(s: &str) -> impl Iterator<Item = String> {
    s.split_whitespace().map(str::to_owned)
}

struct Settings {
    ini: Option<HashMap<String, String>>,
    position: HashMap<String, String>,
    /// The feeder this PC is linked as, or why `link.ini` can't say.
    link: Result<Option<String>, String>,
}

impl Settings {
    fn read(p: &Paths) -> Settings {
        let mut position = read_ini(&p.data.join("position.ini")).unwrap_or_default();
        position.retain(|k, _| ["lat", "lon", "alt"].contains(&k.as_str()));
        Settings {
            ini: read_ini(&p.data.join("feeder.ini")),
            position,
            link: read_link(&p.data.join("state").join("link.ini")),
        }
    }

    /// A setting that is there and not empty.
    fn get(&self, key: &str) -> Option<&str> {
        self.position
            .get(key)
            .filter(|v| !v.is_empty())
            .or_else(|| self.ini.as_ref()?.get(key).filter(|v| !v.is_empty()))
            .map(String::as_str)
    }

    fn need_ini(&self) -> Result<(), Plan> {
        match self.ini {
            Some(_) => Ok(()),
            None => bad("feeder.ini is missing or can't be read. Install the feeder again."),
        }
    }

    /// A setting of letters, digits and `. - _`, and the characters in `also`.
    fn plain(&self, key: &str, also: &str) -> Result<&str, Plan> {
        match self.get(key) {
            None => bad(format!("{key} is missing in feeder.ini")),
            Some(v)
                if v.chars().all(|c| {
                    c.is_ascii_alphanumeric() || ".-_".contains(c) || also.contains(c)
                }) =>
            {
                Ok(v)
            }
            Some(_) => bad(format!(
                "{key} in feeder.ini contains characters that are not allowed"
            )),
        }
    }

    fn number(&self, key: &str) -> Result<&str, Plan> {
        let v = self.get(key).unwrap_or_default();
        let digits = v.strip_prefix('-').unwrap_or(v);
        if digits.bytes().all(|b| b.is_ascii_digit() || b == b'.') && digits.parse::<f64>().is_ok()
        {
            Ok(v)
        } else {
            bad(format!("{key} is not a number"))
        }
    }

    /// `COM1` to `COM999`.
    fn com_port(&self, key: &str) -> Result<Option<String>, Plan> {
        let Some(v) = self.get(key) else {
            return Ok(None);
        };
        match v.split_at_checked(3) {
            Some((com, n)) if com.eq_ignore_ascii_case("COM") && digits(n, 1, 3) => {
                Ok(Some(format!("COM{n}")))
            }
            _ => bad(format!(
                "{key} in feeder.ini must be a COM port such as COM3"
            )),
        }
    }

    fn is(&self, key: &str, value: &str) -> bool {
        self.get(key).is_some_and(|v| v.eq_ignore_ascii_case(value))
    }

    fn linked(&self) -> Option<&str> {
        self.link.as_ref().ok()?.as_deref()
    }

    fn link_problem(&self) -> Option<String> {
        self.link.as_ref().err().map(|why| {
            format!("link.ini can't be used ({why}): carrying on as if this PC is not linked")
        })
    }

    fn readsb(&self, p: &Paths) -> Planned {
        self.need_ini()?;
        let gain = match self.get("gain") {
            Some(_) => self.plain("gain", "")?,
            None => "auto",
        };
        let mut note = self.link_problem();
        let mut net = String::new();
        if let Some(uuid) = self.linked() {
            let port = crate::config::DEFAULT_WINDOWS_PORTS.0;
            net = format!(
                " --net-connector 127.0.0.1,{port},beast_reduce_plus_out,uuid={uuid} --net-connector-delay 5"
            );
        } else if self.get("host").is_some() {
            let (host, port, uuid) = (
                self.plain("host", ":")?,
                self.plain("port", "")?,
                self.plain("uuid", "")?,
            );
            net = format!(" --net-connector {host},{port},beast_reduce_plus_out,uuid={uuid}");
        } else {
            note.get_or_insert_with(|| {
                "this PC is not linked to oceania.watch yet, so it receives but sends nowhere. Link it on the Account tab (tray icon, Account).".into()
            });
        }
        let serial = self.com_port("aircraft_port")?.is_some();
        if serial {
            net += &format!(" --net-connector 127.0.0.1,{SERIAL_AIRCRAFT},beast_in");
        }
        if self.get("lat").is_some() && self.get("lon").is_some() {
            net += &format!(
                " --lat {} --lon {}",
                self.number("lat")?,
                self.number("lon")?
            );
        }
        if !self.is("mlat", "0") {
            net += &format!(
                " --net-beast-reduce-optimize-for-mlat --net-bind-address 127.0.0.1 --net-bo-port {BEAST_OUT}"
            );
        }
        let receiver = if self.is("receiver", "none") || (serial && self.is("receiver", "serial")) {
            "--net-only".to_owned()
        } else if self.get("dongle").is_some() {
            format!(
                "--device-type rtlsdr --device {} --gain {gain}",
                self.plain("dongle", "")?
            )
        } else if self.get("ais_dongle").is_some() {
            return bad(
                "with an RTL-SDR for ships, choose the one for aircraft too (Settings): the first one may be the one for ships",
            );
        } else {
            format!("--device-type rtlsdr --gain {gain}")
        };
        let mut args: Vec<_> =
            words(&format!("{receiver} --net --quiet{net} --write-json")).collect();
        // What the tray's map page reads.
        args.push(p.data.join("run").display().to_string());
        args.extend(words("--write-json-every 1 --stats-every 300"));
        Ok(Plan::Run {
            cmd: Cmd {
                program: p.app.join("readsb.exe"),
                args,
            },
            note,
        })
    }

    fn mlat(&self, p: &Paths) -> Planned {
        self.need_ini()?;
        if self.is("receiver", "none") {
            return off("this PC has no receiver for aircraft");
        }
        if self.is("receiver", "serial") {
            return off("the serial receiver gives no exact times, which MLAT needs");
        }
        if self.is("mlat", "0") {
            return off("MLAT is turned off in feeder.ini");
        }
        let to = if let Some(uuid) = self.linked() {
            // The server puts in the position set on the website: this one only fills the place.
            let port = crate::config::DEFAULT_WINDOWS_PORTS.1;
            format!(
                "--server 127.0.0.1:{port} --lat 90 --lon 0 --alt 0 --user {uuid} --uuid {uuid}"
            )
        } else {
            let host = if self.get("mlathost").is_some() {
                self.plain("mlathost", ":")?
            } else if self.get("host").is_some() {
                self.plain("host", ":")?
            } else {
                return off(
                    "this PC is not linked to oceania.watch yet. Link it on the Account tab (tray icon, Account)",
                );
            };
            if self.get("lat").is_none() || self.get("lon").is_none() {
                return off("no antenna position: set it with the feeder icon's Antenna position");
            }
            if self.get("alt").is_none() {
                return off("no antenna altitude: set it with the feeder icon's Antenna position");
            }
            let port = match self.get("mlatport") {
                Some(_) => self.plain("mlatport", "")?,
                None => "40147",
            };
            let uuid = self.plain("uuid", "")?;
            format!(
                "--server {host}:{port} --lat {} --lon {} --alt {} --user feeder-{} --uuid {uuid}",
                self.number("lat")?,
                self.number("lon")?,
                self.number("alt")?,
                uuid.get(..8).unwrap_or(uuid),
            )
        };
        let args = format!("mlat --input 127.0.0.1:{BEAST_OUT} {to}");
        Ok(Plan::Run {
            cmd: Cmd {
                program: p.app.join("oceania-feeder.exe"),
                args: words(&args).collect(),
            },
            note: self.link_problem(),
        })
    }

    fn aircraft(&self, p: &Paths) -> Planned {
        let Some(port) = self.com_port("aircraft_port")? else {
            return off("no serial receiver for aircraft set (Settings)");
        };
        let args = format!("aircraft --serial {port} --listen {SERIAL_AIRCRAFT}");
        Ok(run(
            p.app.join("oceania-feeder.exe"),
            words(&args).collect(),
        ))
    }

    fn ais_radio(&self, p: &Paths) -> Planned {
        if self.get("ais_dongle").is_none() {
            return off("no RTL-SDR for ships set (Settings)");
        }
        let dongle = self.plain("ais_dongle", "")?;
        if self.get("dongle") == Some(dongle) {
            return bad(
                "dongle and ais_dongle in feeder.ini are the same one: it can only do one of them",
            );
        }
        // -X OFF: nothing is shared with AIS-catcher's own website.
        let args = format!("-d {dongle} -X OFF -q -u 127.0.0.1 {AIS_SENTENCES}");
        Ok(run(p.app.join("ais-catcher.exe"), words(&args).collect()))
    }

    fn ais(&self, p: &Paths) -> Planned {
        let port = self.com_port("ais_port")?;
        let radio = self.get("ais_dongle").is_some();
        if port.is_none() && !radio {
            return off("no AIS receiver set (Settings, Ships)");
        }
        let mut args = "ais".to_owned();
        if let Some(port) = port {
            let baud = self.get("ais_baud").unwrap_or("38400");
            if !digits(baud, 4, 6) {
                return bad("ais_baud in feeder.ini must be a number such as 38400");
            }
            args += &format!(" --serial {port} --baud {baud}");
        }
        if radio {
            args += &format!(" --udp {AIS_SENTENCES}");
        }
        Ok(with_token(p, None, &args))
    }

    fn rid(&self, p: &Paths) -> Planned {
        if self.is("rid", "off") || self.is("rid", "0") {
            return off("Remote ID is off (rid=off in feeder.ini)");
        }
        Ok(with_token(p, None, "rid"))
    }

    fn drones(&self, p: &Paths) -> Planned {
        let Some(at) = self.get("antsdr") else {
            return off("no ANTSDR set (Settings, Drones)");
        };
        if !crate::drones::is_antsdr(at) {
            return bad("antsdr in feeder.ini must be an address such as 192.168.1.10");
        }
        let mut args = format!("drones --antsdr {at}");
        if let Some(port) = self.get("antsdr_port") {
            if !crate::drones::is_port(port) {
                return bad("antsdr_port in feeder.ini must be a number from 1024 to 65535");
            }
            args += &format!(" --port {port}");
        }
        Ok(with_token(p, None, &args))
    }
}

fn helper(p: &Paths) -> Plan {
    let mut plan = with_token(
        p,
        Some(p.data.join("helper").join("state")),
        "run --link-ini",
    );
    if let Plan::Run { cmd, .. } = &mut plan {
        let link = p.data.join("state").join("link.ini");
        cmd.args.push(link.display().to_string());
    }
    plan
}

/// oceania-feeder itself, with the settings file that holds the token.
fn with_token(p: &Paths, state: Option<PathBuf>, args: &str) -> Plan {
    let config = p.data.join("helper").join("helper.toml");
    let mut all = vec!["--config".to_owned(), config.display().to_string()];
    if let Some(s) = state {
        all.extend(["--state-dir".to_owned(), s.display().to_string()]);
    }
    all.extend(words(args));
    run(p.app.join("oceania-feeder.exe"), all)
}

/// A whole number of `min` to `max` digits, the first not 0.
pub(crate) fn digits(s: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&s.len()) && !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit())
}

/// `key=value` lines: keys in lower case, spaces left out, the last one of a key counts.
pub(crate) fn read_ini(path: &Path) -> Option<HashMap<String, String>> {
    let mut bytes = Vec::new();
    let f = std::fs::File::open(path).ok()?;
    f.take(MAX_FILE).read_to_end(&mut bytes).ok()?;
    let clean = |s: &str| s.trim().replace(' ', "");
    Some(
        String::from_utf8_lossy(&bytes)
            .lines()
            .filter(|l| !l.starts_with(';'))
            .filter_map(|l| l.split_once('='))
            .map(|(k, v)| (clean(k).to_lowercase(), clean(v)))
            .collect(),
    )
}

pub(crate) fn read_link(path: &Path) -> Result<Option<String>, String> {
    let Some(ini) = read_ini(path) else {
        return Ok(None);
    };
    match ini.get("linked").map(String::as_str) {
        Some("0") => return Ok(None),
        Some("1") => {}
        _ => return Err("no linked=0 or linked=1 line".into()),
    }
    match ini.get("uuid").filter(|u| !u.is_empty()) {
        None => Err("linked=1 without a uuid".into()),
        // Only the usual form with hyphens; the parser takes others too.
        Some(u) if u.len() == 36 && uuid::Uuid::try_parse(u).is_ok() => Ok(Some(u.clone())),
        Some(_) => Err("the uuid is not a UUID".into()),
    }
}
