//! What the tray icon says: worked out from the services' logs, oceania-feeder's answer and readsb's
//! `aircraft.json`. Nothing here asks the system anything; [`Facts`] holds what was found out.

use std::collections::HashMap;

use serde_json::Value;

/// What to do when readsb finds no RTL-SDR it can use (none plugged in, or no driver for it).
/// The driver has its own installer; this is the one place that names it.
pub const DONGLE_HELP: &str = "Plug it in, or run RtlSdrDriverSetup.exe once.";
pub const WEBSITE: &str = "https://my.oceania.watch";
/// `aircraft.json` older than this is a receiver that stopped.
const OLD_DATA: f64 = 15.0;

/// A look at everything the status rests on.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    /// The feeder service: `running`, `stopped`...; `None` when not installed.
    pub service: Option<String>,
    pub ini: HashMap<String, String>,
    /// `link.ini` says this PC is linked.
    pub ini_linked: bool,
    /// oceania-feeder's `/api/link`; `None` when it doesn't answer.
    pub link: Option<Value>,
    pub feeder_log: String,
    pub aircraft_log: String,
    pub mlat_log: String,
    /// readsb has a connection to the owner's own server, and if not, whether that can be reached.
    pub own_connected: bool,
    pub own_reachable: Option<bool>,
    pub aircraft: Option<Value>,
    pub now: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    /// All is well.
    Green,
    /// Running, but something is off.
    Amber,
    /// Not running, or the server refuses this PC.
    Red,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Dongle {
    #[default]
    Unknown,
    Ok,
    Missing,
}

impl Dongle {
    pub fn name(self) -> &'static str {
        match self {
            Dongle::Unknown => "unknown",
            Dongle::Ok => "ok",
            Dongle::Missing => "missing",
        }
    }
}

/// What the icon, its menu and its messages show.
#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub level: Level,
    pub linked: bool,
    pub dongle: Dongle,
    /// The grey lines at the top of the menu.
    pub lines: Vec<String>,
    pub tip: String,
    /// Said when the level changes to this one.
    pub words: String,
}

/// `text` after `start`, when that is in it (any case).
fn after<'a>(text: &'a str, start: &str) -> Option<&'a str> {
    // ASCII only changes case in place, so the position holds in the original.
    let at = text.to_ascii_lowercase().find(start)?;
    Some(&text[at + start.len()..])
}

/// The dongle as readsb last spoke of it, and its name.
pub fn dongle_in(log: &str) -> (Dongle, String) {
    const GONE: [&str; 10] = [
        "no supported devices",
        "no supported rtlsdr devices",
        "usb_claim_interface",
        "rtlsdr_open",
        "no device matching",
        "error querying device",
        "sdropen() failed",
        "error opening",
        "failed to open",
        "rtlsdr: error",
    ];
    let (mut state, mut dev, mut tuner) = (Dongle::Unknown, String::new(), String::new());
    for l in log.lines() {
        let low = l.to_ascii_lowercase();
        if let Some((_, name)) = after(l, "rtlsdr: using device #").and_then(|r| r.split_once(": "))
        {
            state = Dongle::Ok;
            dev = name.split(['(', '"']).next().unwrap_or("").trim().into();
            tuner.clear();
        } else if let Some((name, _)) = after(l, "found ").and_then(|r| r.split_once(" tuner")) {
            state = Dongle::Ok;
            tuner = name.into();
        } else if GONE.iter().any(|g| low.contains(g)) {
            (state, dev, tuner) = (Dongle::Missing, String::new(), String::new());
        } else if low.contains("readsb starting up") || low.contains("readsb version:") {
            (state, dev, tuner) = (Dongle::Unknown, String::new(), String::new());
        }
    }
    let name = [dev, tuner]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    (state, name)
}

/// The serial receiver for aircraft, from oceania-feeder's last words about it.
pub fn serial_in(log: &str) -> Dongle {
    let Some(said) = log.lines().rev().find_map(|l| after(l, "aircraft: ")) else {
        return Dongle::Unknown;
    };
    if said.starts_with("reading COM") {
        Dongle::Ok
    } else if said.starts_with("can't open")
        || said.starts_with("can't read")
        || said.contains("went away")
        || said.contains(" is an AIS")
    {
        Dongle::Missing
    } else {
        Dongle::Unknown
    }
}

/// How MLAT is doing with the owner's own server: its last words about it.
pub fn mlat_in(log: &str) -> String {
    log.lines()
        .rev()
        .find_map(|l| after(l, "mlat: "))
        .unwrap_or("starting...")
        .into()
}

/// How the account link shows. `level`: `None` when it has no say (not linked, nothing going on).
struct Link {
    linked: bool,
    level: Option<Level>,
    account: String,
    feed: String,
    mlat: String,
    connected: bool,
}

fn link(answer: Option<&Value>, ini_linked: bool) -> Link {
    let mut v = Link {
        linked: ini_linked,
        level: None,
        account: "not linked".into(),
        feed: String::new(),
        mlat: String::new(),
        connected: false,
    };
    let Some((l, state)) = answer.and_then(|l| Some((l, l["state"].as_str()?))) else {
        if ini_linked {
            v.level = Some(Level::Amber);
            v.account = "linked, but the feeder service isn't running".into();
            v.feed = "the feeder service isn't running".into();
            v.mlat = v.feed.clone();
        }
        return v;
    };
    v.linked = l["linked"] == true;
    let flow = match state {
        "starting" => "getting a code...",
        "waiting" => "waiting for approval on the website",
        "cancelling" => "cancelling...",
        _ => "",
    };
    if !v.linked {
        if !flow.is_empty() {
            v.level = Some(Level::Amber);
            v.account = format!("not linked - {flow}");
        } else if state == "error" {
            v.account = "not linked - linking did not finish (open Account)".into();
        }
        return v;
    }
    let is = |feed: &str, s: &str| l[feed]["state"] == s;
    let says = |feed: &str| l[feed]["message"].as_str().unwrap_or("starting...").into();
    v.connected = is("beast", "connected");
    v.feed = says("beast");
    v.mlat = says("mlat");
    let mut who = "linked".to_owned();
    if let Some(name) = l["name"].as_str().filter(|n| !n.is_empty()) {
        who += " as ";
        who.extend(name.chars().take(40));
        if name.chars().count() > 40 {
            who += "...";
        }
    }
    (v.level, v.account) = if is("beast", "rejected") || is("mlat", "rejected") {
        let why = "the website no longer accepts this PC - open Account and link again";
        (Some(Level::Red), why.into())
    } else if !flow.is_empty() {
        (Some(Level::Amber), format!("{who} - linking again: {flow}"))
    } else if v.connected {
        (Some(Level::Green), who)
    } else {
        (Some(Level::Amber), who)
    };
    v
}

impl Status {
    /// `before`: the time and message count of the last look, for the message rate.
    pub fn of(f: &Facts, before: &mut Option<(f64, f64)>) -> Status {
        let get = |k: &str| f.ini.get(k).map(String::as_str).unwrap_or("");
        let running = f.service.as_deref() == Some("running");
        let service = f.service.as_deref().unwrap_or("not installed");
        let l = link(f.link.as_ref(), f.ini_linked);

        let (mut dongle, mut name) = (Dongle::Unknown, String::new());
        let serial = get("receiver") == "serial" && !get("aircraft_port").is_empty();
        if running {
            if get("receiver") == "none" {
                (dongle, name) = (Dongle::Ok, "none for aircraft".into());
            } else if serial {
                dongle = serial_in(&f.aircraft_log);
                name = format!("serial receiver on {}", get("aircraft_port"));
            } else {
                (dongle, name) = dongle_in(&f.feeder_log);
            }
        }
        let dongle_line = match (dongle, serial) {
            (Dongle::Ok, true) => format!("Receiver: {name}"),
            (Dongle::Missing, true) => format!("Receiver: {name} NOT FOUND"),
            (Dongle::Unknown, true) if running => format!("Receiver: {name}, nothing heard yet"),
            (Dongle::Ok, _) if name.is_empty() => "Dongle: detected".into(),
            (Dongle::Ok, _) => format!("Dongle: {name}"),
            (Dongle::Missing, _) => format!("Dongle: NOT FOUND. {DONGLE_HELP}"),
            _ if running => "Dongle: checking...".into(),
            _ => "Dongle: n/a".into(),
        };

        // Where the data goes: through oceania-feeder when linked, else to the owner's own server, if any.
        let own = get("host");
        let connected = if l.linked {
            l.connected
        } else {
            !own.is_empty() && f.own_connected
        };
        let feed_line = if l.linked {
            format!("oceania.watch: {}", l.feed)
        } else if own.is_empty() {
            "Not linked to oceania.watch yet - open Account to link this PC".into()
        } else {
            let how = match (connected, f.own_reachable) {
                (true, _) => "connected",
                (_, Some(false)) => "not connected, server unreachable",
                (_, Some(true)) => "not connected, server reachable, retrying",
                _ => "not connected",
            };
            format!("Own server: {how} ({own}:{})", get("port"))
        };

        let mlat = if get("mlat") == "0" {
            "off".into()
        } else if get("receiver") == "none" {
            "off (no receiver for aircraft)".into()
        } else if get("receiver") == "serial" {
            "not with a serial receiver (it gives no exact times)".into()
        } else if !running {
            format!("service {service}")
        } else if l.linked {
            l.mlat.clone()
        } else if own.is_empty() && get("mlathost").is_empty() {
            "starts once this PC is linked".into()
        } else if !super::settings::has_position(&f.ini) {
            "needs antenna position".into()
        } else {
            mlat_in(&f.mlat_log)
        };

        let mut traffic = "no data yet".to_owned();
        let mut count = None;
        let mut fresh = true;
        if let Some((a, at)) = f
            .aircraft
            .as_ref()
            .and_then(|a| Some((a, a["now"].as_f64()?)))
        {
            let list = a["aircraft"].as_array().map(Vec::as_slice).unwrap_or(&[]);
            let placed = list.iter().filter(|a| a["lat"].is_number()).count();
            fresh = f.now - at <= OLD_DATA;
            count = Some(list.len());
            traffic = format!("{} aircraft ({placed} with position)", list.len());
            let messages = a["messages"].as_f64().unwrap_or(0.0);
            if let Some((t, m)) = *before
                && at > t
                && messages >= m
            {
                traffic += &format!(", {:.0} msg/s", (messages - m) / (at - t));
            }
            *before = Some((at, messages));
        }

        let level = if !running || l.level == Some(Level::Red) {
            Level::Red
        } else if dongle == Dongle::Missing || !connected || !fresh || l.level == Some(Level::Amber)
        {
            Level::Amber
        } else {
            Level::Green
        };
        let words = match level {
            Level::Green if l.linked => "Feeder is working and connected to oceania.watch.".into(),
            Level::Green => "Feeder is working and connected to your own server.".into(),
            Level::Red if !running => "The feeder service is not running.".into(),
            Level::Red => {
                "The website no longer accepts this PC. Open Account and link again.".into()
            }
            Level::Amber if dongle == Dongle::Missing && serial => {
                format!(
                    "The {name} was not found. Check its cable, or choose its port in Settings."
                )
            }
            Level::Amber if dongle == Dongle::Missing => format!("No dongle. {DONGLE_HELP}"),
            Level::Amber if connected && fresh => format!("Account: {}", l.account),
            Level::Amber if connected => "No data from the receiver for a while.".into(),
            Level::Amber if l.linked => "Not connected to oceania.watch.".into(),
            Level::Amber if own.is_empty() => {
                "Not linked to oceania.watch yet. Open Account (in this menu) to link this PC."
                    .into()
            }
            Level::Amber => "Not connected to your own server.".into(),
        };
        let mut tip = match level {
            Level::Green => "Oceania Feeder: OK",
            Level::Amber => "Oceania Feeder: attention",
            Level::Red => "Oceania Feeder: stopped",
        }
        .to_owned();
        if let Some(n) = count.filter(|_| running) {
            tip += &format!(" - {n} aircraft");
        }
        Status {
            level,
            linked: l.linked,
            dongle,
            lines: vec![
                format!("Service: {service}"),
                dongle_line,
                feed_line,
                format!("Traffic: {traffic}"),
                format!("MLAT: {mlat}"),
                format!("Account: {}", l.account),
            ],
            tip,
            words,
        }
    }
}
