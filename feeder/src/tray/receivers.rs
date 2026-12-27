//! Which receiver does what: what "Find receivers" on the settings page chooses.

use serde::{Deserialize, Serialize};

use super::settings::Settings;

/// A COM port with something plugged in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Port {
    pub name: String,
    pub daisy: bool,
    /// It has one of the usual USB serial chips, so it is worth listening to.
    #[serde(skip)]
    pub candidate: bool,
}

/// What was heard on a COM port.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Heard {
    pub port: String,
    /// `aerobits`, `aircraft` or `ais`.
    pub kind: String,
    #[serde(default)]
    pub baud: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Found {
    /// Serial numbers of the RTL-SDRs, empty for one without its own; `None`: Windows can't list them.
    pub dongles: Option<Vec<String>>,
    pub serial: Vec<Heard>,
    /// The dAISys' ports.
    pub daisy: Vec<String>,
    /// Another AIS-catcher, not the feeder's, runs on this PC.
    pub catcher: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Job {
    Aircraft,
    Ships,
}

/// What a dongle's serial number says it is for: 1090, or 162 or AIS. Only as a number of its own.
pub fn job(serial: &str) -> Option<Job> {
    let number = |n: &str| {
        serial
            .split(|c: char| !c.is_ascii_digit())
            .any(|d| d.trim_start_matches('0') == n)
    };
    if number("1090") {
        Some(Job::Aircraft)
    } else if number("162") || serial.to_lowercase().contains("ais") {
        Some(Job::Ships)
    } else {
        None
    }
}

/// The serial number in the Windows ID of an RTL-SDR: empty where Windows made one up (with `&` in
/// it), as the dongle has none or the same as another. `None`: not an RTL-SDR.
pub fn dongle_serial(id: &str) -> Option<String> {
    let (start, s) = id.rsplit_once('\\')?;
    if !["USB\\VID_0BDA&PID_2838", "USB\\VID_0BDA&PID_2832"]
        .iter()
        .any(|k| start.eq_ignore_ascii_case(k))
    {
        return None;
    }
    let own = s
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c));
    Some(if own { s } else { "" }.to_owned())
}

/// The settings for the receivers found, and what to tell the owner. What was chosen before stays.
pub fn plan(found: &Found, now: &Settings) -> (Settings, Vec<String>) {
    let mut p = now.clone();
    let mut notes = Vec::new();
    let unknown = found.dongles.is_none();
    let all = found.dongles.clone().unwrap_or_default();
    let unique: Vec<&String> = all
        .iter()
        .filter(|d| !d.is_empty() && all.iter().filter(|o| o == d).count() == 1)
        .collect();
    let of = |j| unique.iter().copied().filter(move |d| job(d) == j);
    if all.len() > 1 && all.len() != unique.len() {
        notes.push("Some RTL-SDRs have the same serial number, or none, and can't be told apart. Give each its own with rtl_eeprom: 00001090 for aircraft, 00000162 for ships.".into());
    }
    if unknown {
        notes.push("Windows couldn't list the RTL-SDRs: choose them yourself.".into());
    }
    if found.catcher {
        notes.push("AIS-catcher runs on this PC already: it keeps its own receiver.".into());
    } else if p.ais_dongle.is_empty()
        && let Some(d) = of(Some(Job::Ships)).next()
        && *d != p.dongle
    {
        p.ais_dongle = d.clone();
    }
    if p.dongle.is_empty() && p.receiver.is_empty() && all.len() > 1 {
        let air: Vec<_> = of(Some(Job::Aircraft)).collect();
        let left: Vec<_> = of(None).filter(|d| **d != p.ais_dongle).collect();
        if let [one] = air[..] {
            p.dongle = one.clone();
        } else if let ([one], false, true) = (
            &left[..],
            p.ais_dongle.is_empty(),
            all.len() == unique.len(),
        ) {
            p.dongle = (*one).clone();
        } else {
            notes.push("There is more than one RTL-SDR: choose the one with the 1090 MHz antenna for aircraft.".into());
        }
    }
    for s in &found.serial {
        if s.kind == "ais" {
            if p.ais_port.is_empty() {
                p.ais_port = s.port.clone();
                p.ais_baud = s.baud.clone();
            }
        } else if p.aircraft_port.is_empty() {
            p.aircraft_port = s.port.clone();
            if s.kind == "aerobits" {
                notes.push(format!(
                    "The Aerobits on {} will be set to send raw messages at 921600 baud, and keeps that.",
                    s.port
                ));
            }
        }
    }
    if p.ais_port.is_empty()
        && let Some(d) = found.daisy.first()
    {
        p.ais_port = d.clone();
        p.ais_baud = crate::ais::DEFAULT_BAUD.to_string();
    }
    if !p.dongle.is_empty() && !all.contains(&p.dongle) && !unknown {
        notes.push(format!(
            "The RTL-SDR for aircraft, {}, isn't plugged in.",
            p.dongle
        ));
    }
    // Without a dongle for aircraft, readsb is told not to look for one. A dongle that is only for
    // ships doesn't count, nor one that may be the other AIS-catcher's.
    let for_aircraft = all.iter().any(|d| {
        (p.ais_dongle.is_empty() || *d != p.ais_dongle)
            && !(found.catcher && job(d) == Some(Job::Ships))
    });
    if !p.receiver.is_empty() {
        p.receiver = if p.aircraft_port.is_empty() {
            "none"
        } else {
            "serial"
        }
        .into();
    } else if p.dongle.is_empty() && !for_aircraft && !unknown {
        if !p.aircraft_port.is_empty() {
            p.receiver = "serial".into();
        } else if !p.ais_dongle.is_empty() {
            p.receiver = "none".into();
            notes.push("There is no receiver for aircraft: only ships are fed.".into());
        }
    }
    (p, notes)
}
