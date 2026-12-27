//! One line per event on stderr, never the token.
//!
//! Every line passes through [`redact`], so even a message built by mistake from a token or an
//! `Authorization` header cannot reach the log. Problems repeated with the same key are logged
//! at most once a minute, with a count of the ones left out.

use std::{
    collections::HashMap,
    io::Write,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use crate::config::TOKEN_PREFIX;

/// Characters after the prefix in the shortened form (12 characters in all).
const SHOWN_CHARS: usize = 3;
/// Repeats of one problem are summarised over this window.
const REPEAT_WINDOW: Duration = Duration::from_secs(60);
/// Most distinct problem keys remembered (the oldest is forgotten).
const MAX_KEYS: usize = 64;

/// Replaces every feeder token (`adsbfeed_` and what follows it) and the credentials of any
/// `Bearer` value with `[hidden]`. The shortened form `status` shows (`adsbfeed_` and three
/// characters) is left as it is.
pub fn redact(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    loop {
        let t = rest.find(TOKEN_PREFIX);
        let b = find_ascii_ci(rest, "bearer ");
        let (at, skip) = match (t, b) {
            (Some(t), Some(b)) if b < t => (b, "bearer ".len()),
            (Some(t), _) => (t, TOKEN_PREFIX.len()),
            (None, Some(b)) => (b, "bearer ".len()),
            (None, None) => break,
        };
        out.push_str(&rest[..at + skip]);
        let tail = &rest[at + skip..];
        let end = tail
            .find(|c: char| !(c.is_ascii_alphanumeric() || "_-.~+/=".contains(c)))
            .unwrap_or(tail.len());
        let shown_form = skip == TOKEN_PREFIX.len() && end <= SHOWN_CHARS;
        out.push_str(if end == 0 || shown_form {
            &tail[..end]
        } else {
            "[hidden]"
        });
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

/// Unicode format characters (category Cf) that can disguise text: bidi controls, zero-width and
/// invisible characters, tags.
pub fn is_format_char(c: char) -> bool {
    matches!(c,
        '\u{00AD}'
        | '\u{0600}'..='\u{0605}'
        | '\u{061C}'
        | '\u{06DD}'
        | '\u{070F}'
        | '\u{0890}'..='\u{0891}'
        | '\u{08E2}'
        | '\u{180E}'
        | '\u{200B}'..='\u{200F}'
        | '\u{202A}'..='\u{202E}'
        | '\u{2060}'..='\u{2064}'
        | '\u{2066}'..='\u{206F}'
        | '\u{FEFF}'
        | '\u{FFF9}'..='\u{FFFB}'
        | '\u{110BD}'
        | '\u{110CD}'
        | '\u{13430}'..='\u{1343F}'
        | '\u{1BCA0}'..='\u{1BCA3}'
        | '\u{1D173}'..='\u{1D17A}'
        | '\u{E0001}'
        | '\u{E0020}'..='\u{E007F}')
}

/// Text from the server as shown to the user: no control or format characters, at most `max`
/// characters, trimmed and redacted.
pub fn shown(s: &str, max: usize) -> String {
    let t: String = s
        .chars()
        .filter(|c| !c.is_control() && !is_format_char(*c))
        .take(max)
        .collect();
    redact(t.trim())
}

fn find_ascii_ci(hay: &str, needle: &str) -> Option<usize> {
    hay.as_bytes()
        .windows(needle.len())
        .position(|w| w.eq_ignore_ascii_case(needle.as_bytes()))
}

type Sink = Box<dyn FnMut(&str) + Send>;

struct Logger {
    sink: Sink,
    seen: HashMap<String, (Instant, u64)>,
}

fn logger() -> &'static Mutex<Logger> {
    static L: OnceLock<Mutex<Logger>> = OnceLock::new();
    L.get_or_init(|| {
        Mutex::new(Logger {
            sink: Box::new(|line| {
                let _ = writeln!(std::io::stderr().lock(), "{line}");
            }),
            seen: HashMap::new(),
        })
    })
}

fn emit(l: &mut Logger, msg: &str) {
    let line = format!("{} {}", utc_now(), redact(msg));
    (l.sink)(&line);
}

/// Logs an event.
pub fn info(msg: &str) {
    let mut l = logger().lock().unwrap_or_else(|e| e.into_inner());
    emit(&mut l, msg);
}

/// Logs a problem; the same `key` again within a minute is only counted, and the count is
/// reported with the next line logged for that key.
pub fn problem(key: &str, msg: &str) {
    let mut l = logger().lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    let line = match l.seen.get_mut(key) {
        Some((at, skipped)) if now.duration_since(*at) < REPEAT_WINDOW => {
            *skipped += 1;
            return;
        }
        Some((at, skipped)) => {
            let n = std::mem::take(skipped);
            *at = now;
            if n > 0 {
                format!("{msg} (and {n} more like it in the last minute or so)")
            } else {
                msg.to_owned()
            }
        }
        None => {
            if l.seen.len() >= MAX_KEYS
                && let Some(oldest) = l
                    .seen
                    .iter()
                    .min_by_key(|(_, v)| v.0)
                    .map(|(k, _)| k.clone())
            {
                l.seen.remove(&oldest);
            }
            l.seen.insert(key.to_owned(), (now, 0));
            msg.to_owned()
        }
    };
    emit(&mut l, &line);
}

/// Sends the log to memory instead of stderr (tests). Returns the captured lines.
pub fn capture() -> Arc<Mutex<Vec<String>>> {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let sink = lines.clone();
    let mut l = logger().lock().unwrap_or_else(|e| e.into_inner());
    l.sink = Box::new(move |line| {
        sink.lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(line.to_owned());
        let _ = writeln!(std::io::stderr().lock(), "{line}");
    });
    lines
}

/// `2026-12-17T09:30:00Z`.
pub fn utc_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    utc(secs)
}

/// A Unix time as `YYYY-MM-DDTHH:MM:SSZ` (civil-from-days, proleptic Gregorian).
pub fn utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Installs a panic hook whose message is redacted, so a panic can never print the token.
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_default();
        let at = info
            .location()
            .map(|l| format!(" at {}:{}", l.file(), l.line()))
            .unwrap_or_default();
        // Not through the logger's lock: a panic while it is held must still be reported.
        let msg = redact(&format!("internal error{at}: {payload}"));
        let _ = writeln!(std::io::stderr().lock(), "{} {msg}", utc_now());
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_and_bearer_values_are_hidden() {
        assert_eq!(
            redact("token adsbfeed_AbC-_x9 here"),
            "token adsbfeed_[hidden] here"
        );
        assert_eq!(
            redact("Authorization: Bearer xyz.abc"),
            "Authorization: Bearer [hidden]"
        );
        assert_eq!(redact("BEARER adsbfeed_q"), "BEARER [hidden]");
        assert_eq!(redact("Bearer abc"), "Bearer [hidden]");
        assert_eq!(
            redact("a adsbfeed_1234 b adsbfeed_5678"),
            "a adsbfeed_[hidden] b adsbfeed_[hidden]"
        );
        assert_eq!(redact("plain words"), "plain words");
        assert_eq!(redact("adsbfeed_"), "adsbfeed_");
        assert_eq!(redact("token adsbfeed_abc…"), "token adsbfeed_abc…");
        assert_eq!(redact("adsbfeed_abcd"), "adsbfeed_[hidden]");
    }

    #[test]
    fn utc_formats() {
        assert_eq!(utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc(1_797_500_000), "2026-12-17T09:33:20Z");
        assert_eq!(utc(951_782_400), "2000-02-29T00:00:00Z");
    }
}
