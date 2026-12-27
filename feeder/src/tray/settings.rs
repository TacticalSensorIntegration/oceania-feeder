//! The settings page's part of `feeder.ini`: the rules for it, and writing it.

use std::{collections::HashMap, io, path::Path};

use serde::{Deserialize, Serialize};

use crate::{
    drones,
    feeder::{digits, read_ini},
};

/// What the page can change. Empty: not set.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub gain: String,
    /// A server of the owner's own; used only while this PC isn't linked.
    pub host: String,
    pub port: String,
    pub mlat: bool,
    /// The serial number of the RTL-SDR for aircraft; empty for the first one.
    pub dongle: String,
    /// Empty: an RTL-SDR. `serial`: only the serial receiver. `none`: nothing for aircraft.
    pub receiver: String,
    pub aircraft_port: String,
    pub ais_port: String,
    pub ais_baud: String,
    pub ais_dongle: String,
    /// The address of an ANTSDR that sends DJI DroneID here.
    pub antsdr: String,
    /// The port it sends to on this PC.
    pub antsdr_port: String,
}

fn or(s: &str, other: &str) -> String {
    if s.is_empty() { other } else { s }.to_owned()
}

fn plain(s: &str, also: &str) -> bool {
    s.chars()
        .all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c) || also.contains(c))
}

/// `COM1` to `COM999`.
pub fn is_com(s: &str) -> bool {
    s.strip_prefix("COM").is_some_and(|n| digits(n, 1, 3))
}

pub fn is_baud(s: &str) -> bool {
    digits(s, 4, 6) && s.parse().is_ok_and(|b| (1200..=921_600).contains(&b))
}

impl Settings {
    pub fn from_ini(ini: &HashMap<String, String>) -> Settings {
        let get = |k: &str| ini.get(k).cloned().unwrap_or_default();
        Settings {
            gain: or(&get("gain"), "auto"),
            host: get("host"),
            port: get("port"),
            mlat: get("mlat") != "0",
            dongle: get("dongle"),
            receiver: get("receiver").to_lowercase(),
            aircraft_port: get("aircraft_port").to_uppercase(),
            ais_port: get("ais_port").to_uppercase(),
            ais_baud: or(&get("ais_baud"), "38400"),
            ais_dongle: get("ais_dongle"),
            antsdr: get("antsdr"),
            antsdr_port: or(&get("antsdr_port"), &drones::DEFAULT_PORT.to_string()),
        }
    }

    /// The same with spaces around the values gone and what may be left out filled in.
    pub fn tidy(mut self) -> Settings {
        for v in [
            &mut self.gain,
            &mut self.host,
            &mut self.port,
            &mut self.dongle,
            &mut self.receiver,
            &mut self.aircraft_port,
            &mut self.ais_port,
            &mut self.ais_baud,
            &mut self.ais_dongle,
            &mut self.antsdr,
            &mut self.antsdr_port,
        ] {
            *v = v.trim().to_owned();
        }
        self.gain = or(&self.gain.to_lowercase(), "auto");
        self.antsdr_port = or(&self.antsdr_port, &drones::DEFAULT_PORT.to_string());
        self
    }

    /// Why these can't be saved, in words for the page. What passes here is accepted by
    /// [`crate::feeder`] too. `needs_position`: this PC isn't linked and has no antenna position.
    pub fn check(&self, needs_position: bool) -> Result<(), &'static str> {
        let no = |bad: bool, why| if bad { Err(why) } else { Ok(()) };
        no(
            !plain(&self.host, ":"),
            "The host may only contain letters, digits and . - _ :",
        )?;
        let port_ok = digits(&self.port, 1, 5) && self.port.parse::<u16>().is_ok();
        no(
            !(self.host.is_empty() && self.port.is_empty()) && !port_ok,
            "Port must be a number from 1 to 65535.",
        )?;
        let gain_ok = self.gain == "auto"
            || (self.gain.starts_with(|c: char| c.is_ascii_digit())
                && self.gain.ends_with(|c: char| c.is_ascii_digit())
                && self.gain.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                && self.gain.parse::<f64>().is_ok());
        no(!gain_ok, "Gain must be \"auto\" or a number such as 38.6.")?;
        let set = |s: &str| !s.is_empty();
        no(
            set(&self.ais_port) && !is_com(&self.ais_port),
            "The AIS receiver must be a COM port such as COM3.",
        )?;
        no(
            set(&self.ais_port) && !is_baud(&self.ais_baud),
            "The AIS speed must be a number such as 38400.",
        )?;
        no(
            set(&self.aircraft_port) && !is_com(&self.aircraft_port),
            "The serial receiver for aircraft must be a COM port such as COM3.",
        )?;
        no(
            set(&self.aircraft_port) && self.aircraft_port == self.ais_port,
            "One COM port can't be both the aircraft and the ship receiver.",
        )?;
        no(
            !plain(&self.dongle, "") || !plain(&self.ais_dongle, ""),
            "A dongle's serial number may only contain letters, digits and . - _",
        )?;
        no(
            set(&self.ais_dongle) && self.ais_dongle == self.dongle,
            "One RTL-SDR can't do both aircraft and ships.",
        )?;
        no(
            !["", "serial", "none"].contains(&self.receiver.as_str()),
            "The receiver for aircraft must be an RTL-SDR, a serial receiver or none.",
        )?;
        no(
            self.receiver == "serial" && !set(&self.aircraft_port),
            "Choose the COM port of the serial receiver for aircraft.",
        )?;
        no(
            set(&self.antsdr) && !drones::is_antsdr(&self.antsdr),
            drones::BAD_ADDRESS,
        )?;
        no(
            set(&self.antsdr) && !drones::is_port(&self.antsdr_port),
            drones::BAD_PORT,
        )?;
        no(
            self.receiver == "none"
                && !set(&self.ais_dongle)
                && !set(&self.ais_port)
                && !set(&self.antsdr),
            "Choose a receiver: there is none for aircraft, ships or drones.",
        )?;
        no(
            set(&self.ais_dongle) && !set(&self.dongle) && !set(&self.receiver),
            "With an RTL-SDR for ships, choose which one is for aircraft too (or that there is none): \"The first one\" could be the one for ships.",
        )?;
        no(
            self.mlat && set(&self.host) && needs_position,
            "MLAT needs the antenna position (including height). Set it on the Antenna position tab first, or untick the MLAT option.",
        )
    }

    fn lines(&self) -> [(&'static str, &str); 12] {
        // A speed or a port without its receiver says nothing.
        let with = |receiver: &str, v| if receiver.is_empty() { "" } else { v };
        let baud = with(&self.ais_port, &self.ais_baud);
        [
            ("host", &self.host),
            ("port", &self.port),
            ("gain", &self.gain),
            ("mlat", if self.mlat { "1" } else { "0" }),
            ("ais_port", &self.ais_port),
            ("ais_baud", baud),
            ("dongle", &self.dongle),
            ("ais_dongle", &self.ais_dongle),
            ("aircraft_port", &self.aircraft_port),
            ("receiver", &self.receiver),
            ("antsdr", &self.antsdr),
            ("antsdr_port", with(&self.antsdr, &self.antsdr_port)),
        ]
    }

    /// Writes these into `feeder.ini`; every other line (the uuid, a note) stays. Written in place,
    /// so the file keeps its permissions.
    pub fn save(&self, ini: &Path) -> io::Result<()> {
        let old = match std::fs::read(ini) {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => "[feeder]\r\n".to_owned(),
            Err(e) => return Err(e),
        };
        std::fs::write(ini, updated(&old, &self.lines()))
    }
}

/// `text` with these keys set, each once; an empty value takes its line out.
fn updated(text: &str, set: &[(&str, &str)]) -> String {
    let mut left: Vec<_> = set.iter().filter(|(_, v)| !v.is_empty()).collect();
    let mut out = String::new();
    let mut line = |l: &str| {
        out.push_str(l);
        out.push_str("\r\n");
    };
    for l in text.lines() {
        let key = l.split_once('=').map(|(k, _)| k.trim().to_lowercase());
        if !set.iter().any(|(k, _)| key.as_deref() == Some(*k)) {
            line(l);
        } else if let Some(i) = left.iter().position(|(k, _)| key.as_deref() == Some(*k)) {
            let (k, v) = left.remove(i);
            line(&format!("{k}={v}"));
        }
    }
    for (k, v) in left {
        line(&format!("{k}={v}"));
    }
    out
}

/// `feeder.ini` with the position of `position.ini` over its own, and nothing else from there.
pub fn read_all(data: &Path) -> HashMap<String, String> {
    let mut all = read_ini(&data.join("feeder.ini")).unwrap_or_default();
    let pos = read_ini(&data.join("position.ini")).unwrap_or_default();
    all.extend(
        pos.into_iter()
            .filter(|(k, _)| ["lat", "lon", "alt", "alt_amsl", "agl"].contains(&k.as_str())),
    );
    all
}

/// The antenna position is there, with its height.
pub fn has_position(ini: &HashMap<String, String>) -> bool {
    ["lat", "lon", "alt"]
        .iter()
        .all(|k| ini.get(*k).is_some_and(|v| !v.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_update_keeps_every_other_line_and_leaves_each_key_once() {
        let old =
            "[feeder]\r\n; my note=1\r\nhost=a\r\nuuid=u-1\r\nGain = 5\r\ngain=6\r\nrid=off\r\n";
        let new = updated(old, &[("host", ""), ("gain", "auto"), ("ais_port", "COM5")]);
        assert_eq!(
            new,
            "[feeder]\r\n; my note=1\r\nuuid=u-1\r\ngain=auto\r\nrid=off\r\nais_port=COM5\r\n"
        );
    }
}
