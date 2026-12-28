//! One line per event on stderr, with the time (UTC). A problem that repeats is logged at most once a minute.

use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const REPEAT: Duration = Duration::from_secs(60);

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// A Unix time as `YYYY-MM-DDTHH:MM:SSZ`.
fn utc(secs: u64) -> String {
    let (mut day, s) = (secs / 86_400, secs % 86_400);
    let mut year = 1970;
    let leap = |y: u64| y.is_multiple_of(4) && !y.is_multiple_of(100) || y.is_multiple_of(400);
    while day >= 365 + u64::from(leap(year)) {
        day -= 365 + u64::from(leap(year));
        year += 1;
    }
    let mut month = 1;
    for len in [
        31,
        28 + u64::from(leap(year)),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ] {
        if day < len {
            break;
        }
        day -= len;
        month += 1;
    }
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    format!("{year}-{month:02}-{:02}T{h:02}:{m:02}:{s:02}Z", day + 1)
}

pub fn info(msg: &str) {
    eprintln!("{} {msg}", utc(unix_now()));
}

/// The same `key` again within a minute is only counted.
pub fn problem(key: &'static str, msg: &str) {
    static SEEN: OnceLock<Mutex<HashMap<&'static str, (Instant, u64)>>> = OnceLock::new();
    let mut seen = SEEN
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let more = match seen.get_mut(key) {
        Some((at, left_out)) if at.elapsed() < REPEAT => {
            *left_out += 1;
            return;
        }
        Some((_, left_out)) => *left_out,
        None => 0,
    };
    seen.insert(key, (Instant::now(), 0));
    if more > 0 {
        info(&format!(
            "{msg} (and {more} more like it in the last minute or so)"
        ));
    } else {
        info(msg);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn dates() {
        for (secs, want) in [
            (0, "1970-01-01T00:00:00Z"),
            (951_782_400, "2000-02-29T00:00:00Z"),
            (1_798_761_599, "2026-12-31T23:59:59Z"),
            (4_107_542_400, "2100-03-01T00:00:00Z"),
        ] {
            assert_eq!(super::utc(secs), want);
        }
    }
}
