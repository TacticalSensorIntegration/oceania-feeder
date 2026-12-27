//! The config file (TOML): `server`, `token`, `uuid`, `beast_port`, `mlat_port`, `link_port`,
//! `map_port`.
//!
//! Errors about it say which file and line, never what the line holds (it may be the token).

use std::{
    fmt,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    str::FromStr,
};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const DEFAULT_SERVER: &str = "feed.oceania.watch";
pub const TOKEN_PREFIX: &str = "adsbfeed_";
/// Longest token accepted (the server's own limit).
const MAX_TOKEN_LEN: usize = 128;
/// Longest config file read.
const MAX_FILE: u64 = 64 * 1024;

/// Local ports: Linux keeps clear of readsb's and dump1090-fa's 30104.
pub const DEFAULT_WINDOWS_PORTS: (u16, u16) = (30104, 30147);
#[cfg(windows)]
pub const DEFAULT_PORTS: (u16, u16) = DEFAULT_WINDOWS_PORTS;
#[cfg(not(windows))]
pub const DEFAULT_PORTS: (u16, u16) = (30604, 30647);

/// The local link endpoint's port (see `link_api`): on by default on Windows, where the tray's
/// page uses it; off on Linux unless `link_port` is set. `link_port = 0` turns it off.
#[cfg(windows)]
pub const DEFAULT_LINK_PORT: Option<u16> = Some(30148);
#[cfg(not(windows))]
pub const DEFAULT_LINK_PORT: Option<u16> = None;

/// The local map's port (see `map`): on by default on Linux, where a computer without a screen
/// shows its map to the local network; off on Windows, where the tray serves its own.
/// `map_port = 0` turns it off.
#[cfg(windows)]
pub const DEFAULT_MAP_PORT: Option<u16> = None;
#[cfg(not(windows))]
pub const DEFAULT_MAP_PORT: Option<u16> = Some(8504);

/// Where the config lives unless `--config` says otherwise: where the installers put it.
pub fn default_path() -> PathBuf {
    #[cfg(windows)]
    {
        let base = std::env::var_os("ProgramData").unwrap_or_else(|| "C:\\ProgramData".into());
        PathBuf::from(base)
            .join("Oceania Feeder")
            .join("helper")
            .join("helper.toml")
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/etc/oceania-feeder/feeder.toml")
    }
}

/// The feeder token. Its `Debug` and `Display` show only the first 12 characters.
#[derive(Clone, PartialEq, Eq)]
pub struct Token(String);

impl Token {
    /// A token as the server issues them: `adsbfeed_` and printable ASCII, at most 128 bytes.
    pub fn parse(s: &str) -> Option<Token> {
        (s.starts_with(TOKEN_PREFIX)
            && s.len() > TOKEN_PREFIX.len()
            && s.len() <= MAX_TOKEN_LEN
            && s.bytes().all(|b| b.is_ascii_graphic()))
        .then(|| Token(s.to_owned()))
    }

    /// The secret itself, for the `Authorization` header only.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// The first 12 characters and an ellipsis, as `status` shows it.
    pub fn shown(&self) -> String {
        format!("{}…", &self.0[..12.min(self.0.len())])
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.shown())
    }
}

impl fmt::Display for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.shown())
    }
}

/// The feed server: a host name (or IPv4 address) and an optional port, default 443.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    host: String,
    port: Option<u16>,
}

impl Server {
    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port.unwrap_or(443)
    }
}

impl Default for Server {
    fn default() -> Self {
        DEFAULT_SERVER.parse().expect("default server is valid")
    }
}

impl fmt::Display for Server {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.port {
            Some(p) => write!(f, "{}:{p}", self.host),
            None => f.write_str(&self.host),
        }
    }
}

impl FromStr for Server {
    type Err = &'static str;

    /// `host`, `host:port`, or the same after `https://` or `wss://` with an optional `/`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        const BAD: &str = "should be a host name such as feed.oceania.watch, optionally with :port";
        let s = s.trim();
        let s = s
            .strip_prefix("https://")
            .or_else(|| s.strip_prefix("wss://"))
            .unwrap_or(s);
        let s = s.strip_suffix('/').unwrap_or(s);
        let (host, port) = match s.rsplit_once(':') {
            Some((h, p)) => (h, Some(p.parse::<u16>().map_err(|_| BAD)?)),
            None => (s, None),
        };
        let label_ok = |l: &str| {
            !l.is_empty()
                && l.len() <= 63
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !l.starts_with('-')
                && !l.ends_with('-')
        };
        if host.is_empty() || host.len() > 253 || !host.split('.').all(label_ok) || port == Some(0)
        {
            return Err(BAD);
        }
        Ok(Server {
            host: host.to_ascii_lowercase(),
            port,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub server: Server,
    pub token: Option<Token>,
    pub uuid: Option<Uuid>,
    pub beast_port: u16,
    pub mlat_port: u16,
    /// Where the local link endpoint listens on 127.0.0.1, if anywhere.
    pub link_port: Option<u16>,
    /// Where the local map listens on every address (the local network), if anywhere.
    pub map_port: Option<u16>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            server: Server::default(),
            token: None,
            uuid: None,
            beast_port: DEFAULT_PORTS.0,
            mlat_port: DEFAULT_PORTS.1,
            link_port: DEFAULT_LINK_PORT,
            map_port: DEFAULT_MAP_PORT,
        }
    }
}

/// The settings this version knows; others are warned about and ignored (a newer installer may
/// write settings an older helper doesn't know).
const KNOWN: [&str; 7] = [
    "server",
    "token",
    "uuid",
    "beast_port",
    "mlat_port",
    "link_port",
    "map_port",
];

#[derive(Serialize, Deserialize, Default)]
struct Raw {
    #[serde(skip_serializing_if = "Option::is_none")]
    server: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    uuid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    beast_port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mlat_port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    link_port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    map_port: Option<u16>,
}

/// A config file that can't be used, in plain words. Never quotes the file's content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    /// There is no file yet: not linked.
    Missing(PathBuf),
    Unreadable(PathBuf, String),
    Invalid {
        path: PathBuf,
        line: Option<usize>,
        problem: String,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Missing(p) => write!(
                f,
                "There is no settings file at {} yet. Run `oceania-feeder link` to set this feeder up.",
                p.display()
            ),
            ConfigError::Unreadable(p, why) => {
                write!(f, "Can't read the settings file {}: {why}.", p.display())
            }
            ConfigError::Invalid {
                path,
                line: Some(n),
                problem,
            } => write!(
                f,
                "The settings file {} has a problem on line {n}: {problem}. Fix that line, or run `oceania-feeder link` again.",
                path.display()
            ),
            ConfigError::Invalid {
                path,
                line: None,
                problem,
            } => write!(
                f,
                "The settings file {} has a problem: {problem}. Fix it, or run `oceania-feeder link` again.",
                path.display()
            ),
        }
    }
}

fn io_words(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::PermissionDenied => {
            "permission denied (make it readable by the service's user, or run this with sudo)"
                .into()
        }
        io::ErrorKind::NotFound => "it does not exist".into(),
        _ => crate::log::redact(&e.to_string()),
    }
}

/// Reads and checks the config file.
pub fn load(path: &Path) -> Result<Config, ConfigError> {
    load_with_warnings(path).map(|(c, _)| c)
}

/// Reads and checks the config file; also returns warnings (settings this version ignores).
pub fn load_with_warnings(path: &Path) -> Result<(Config, Vec<String>), ConfigError> {
    let meta = match fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err(ConfigError::Missing(path.to_owned()));
        }
        Err(e) => return Err(ConfigError::Unreadable(path.to_owned(), io_words(&e))),
    };
    if meta.len() > MAX_FILE {
        return Err(ConfigError::Invalid {
            path: path.to_owned(),
            line: None,
            problem: "it is far too large to be a oceania-feeder settings file".into(),
        });
    }
    let text =
        fs::read(path).map_err(|e| ConfigError::Unreadable(path.to_owned(), io_words(&e)))?;
    let text = String::from_utf8(text).map_err(|_| ConfigError::Invalid {
        path: path.to_owned(),
        line: None,
        problem: "it is not plain text (UTF-8)".into(),
    })?;
    let (c, warnings) =
        parse_with_warnings(&text).map_err(|(line, problem)| ConfigError::Invalid {
            path: path.to_owned(),
            line,
            problem,
        })?;
    let warnings = warnings
        .into_iter()
        .map(|w| format!("The settings file {}: {w}", path.display()))
        .collect();
    Ok((c, warnings))
}

/// Reads the config, or the defaults when the file does not exist yet.
pub fn load_or_default(path: &Path) -> Result<Config, ConfigError> {
    match load(path) {
        Err(ConfigError::Missing(_)) => Ok(Config::default()),
        other => other,
    }
}

/// Parses config text. The error is a line number and a description that never holds a value.
pub fn parse(text: &str) -> Result<Config, (Option<usize>, String)> {
    parse_with_warnings(text).map(|(c, _)| c)
}

/// Parses config text, with a warning (key and line, never the value) for each unknown setting.
pub fn parse_with_warnings(text: &str) -> Result<(Config, Vec<String>), (Option<usize>, String)> {
    let line_of = |span: Option<std::ops::Range<usize>>| {
        span.map(|r| text[..r.start.min(text.len())].matches('\n').count() + 1)
    };
    let raw: Raw = toml::from_str(text).map_err(|e| {
        let msg = e.message();
        // toml's own messages name keys and expected syntax; values are cut off defensively.
        let words: String = if msg.contains("invalid type") || msg.contains("invalid value") {
            "a setting has the wrong kind of value (ports are numbers; server, token and uuid are text in quotes)".into()
        } else if msg.contains("duplicate key") {
            "a setting appears twice".into()
        } else {
            "it is not valid TOML (each line should look like: server = \"feed.oceania.watch\")"
                .into()
        };
        (line_of(e.span()), crate::log::redact(&words))
    })?;
    let line_key = |key: &str| {
        text.lines()
            .position(|l| {
                l.trim_start()
                    .strip_prefix(key)
                    .is_some_and(|r| r.trim_start().starts_with('='))
            })
            .map(|i| i + 1)
    };
    let mut warnings = Vec::new();
    if let Ok(table) = text.parse::<toml::Table>() {
        let mut unknown: Vec<(Option<usize>, &String)> = table
            .keys()
            .filter(|k| !KNOWN.contains(&k.as_str()))
            .map(|k| (line_key(k), k))
            .collect();
        unknown.sort();
        for (line, key) in unknown {
            let key: String = key.chars().filter(|c| !c.is_control()).take(40).collect();
            let at = line.map(|n| format!(" (line {n})")).unwrap_or_default();
            warnings.push(crate::log::redact(&format!(
                "`{key}`{at} is not a setting this version of oceania-feeder knows; it is ignored."
            )));
        }
    }
    let server = match raw.server {
        Some(s) => s
            .parse()
            .map_err(|why: &str| (line_key("server"), format!("server {why}")))?,
        None => Server::default(),
    };
    let token = match raw.token {
        Some(t) => Some(Token::parse(&t).ok_or_else(|| {
            (
                line_key("token"),
                "the token is not a feeder token (it should start with adsbfeed_)".to_owned(),
            )
        })?),
        None => None,
    };
    let uuid = match raw.uuid {
        Some(u) => Some(u.parse::<Uuid>().map_err(|_| {
            (
                line_key("uuid"),
                "uuid is not a feeder ID (like 0b9f3a4e-1c2d-4e5f-8a9b-0c1d2e3f4a5b)".to_owned(),
            )
        })?),
        None => None,
    };
    let port = |p: Option<u16>, default: u16, key: &str| match p {
        Some(0) => Err((line_key(key), format!("{key} must be between 1 and 65535"))),
        Some(p) => Ok(p),
        None => Ok(default),
    };
    // A listener that may be off: 0 turns it off.
    let listener = |p: Option<u16>, default: Option<u16>| match p {
        None => default,
        Some(0) => None,
        on => on,
    };
    let c = Config {
        server,
        token,
        uuid,
        beast_port: port(raw.beast_port, DEFAULT_PORTS.0, "beast_port")?,
        mlat_port: port(raw.mlat_port, DEFAULT_PORTS.1, "mlat_port")?,
        link_port: listener(raw.link_port, DEFAULT_LINK_PORT),
        map_port: listener(raw.map_port, DEFAULT_MAP_PORT),
    };
    Ok((c, warnings))
}

/// The file's text. Ports are written only when they differ from the defaults.
pub fn render(c: &Config) -> String {
    let raw = Raw {
        server: Some(c.server.to_string()),
        uuid: c.uuid.map(|u| u.hyphenated().to_string()),
        token: c.token.as_ref().map(|t| t.expose().to_owned()),
        beast_port: (c.beast_port != DEFAULT_PORTS.0).then_some(c.beast_port),
        mlat_port: (c.mlat_port != DEFAULT_PORTS.1).then_some(c.mlat_port),
        link_port: (c.link_port != DEFAULT_LINK_PORT).then_some(c.link_port.unwrap_or(0)),
        map_port: (c.map_port != DEFAULT_MAP_PORT).then_some(c.map_port.unwrap_or(0)),
    };
    let body = toml::to_string(&raw).unwrap_or_default();
    format!(
        "# oceania-feeder settings, written by `oceania-feeder link`.\n\
         # Keep this file private: the token lets anyone feed as this receiver.\n{body}"
    )
}

/// Writes the config atomically and privately: [`save_for_group`] without a group.
pub fn save(path: &Path, c: &Config) -> io::Result<()> {
    save_for_group(path, c, None)
}

/// A group the settings file may be given to (see [`resolve_group`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Group(u32);

/// Finds a group by name in `/etc/group`, and checks that this process may give a file to it
/// (it runs as root, or is a member). Called before anything is sent to the server, so a typo
/// fails early.
#[cfg(unix)]
pub fn resolve_group(name: &str) -> io::Result<Group> {
    let groups = fs::read_to_string("/etc/group")?;
    let gid = groups
        .lines()
        .filter_map(|l| {
            let mut f = l.split(':');
            let (n, _, gid) = (f.next()?, f.next()?, f.next()?);
            (n == name).then(|| gid.parse::<u32>().ok()).flatten()
        })
        .next()
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("there is no group named {name}"),
            )
        })?;
    if !may_use_group(gid) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "only root (or a member of {name}) can give the settings file to group {name}; run it with sudo"
            ),
        ));
    }
    Ok(Group(gid))
}

#[cfg(not(unix))]
pub fn resolve_group(_name: &str) -> io::Result<Group> {
    Err(io::Error::other("--config-group is only for Linux"))
}

/// Whether this process runs as root or is in group `gid`, from `/proc/self/status` (Linux;
/// elsewhere the answer is yes and chown reports any refusal).
#[cfg(unix)]
fn may_use_group(gid: u32) -> bool {
    let Ok(st) = fs::read_to_string("/proc/self/status") else {
        return true;
    };
    let ids = |key: &str| -> Vec<u32> {
        st.lines()
            .find_map(|l| l.strip_prefix(key))
            .map(|r| {
                r.split_whitespace()
                    .filter_map(|n| n.parse().ok())
                    .collect()
            })
            .unwrap_or_default()
    };
    // Uid: real effective saved fs; Gid likewise; Groups: the supplementary groups.
    ids("Uid:").get(1) == Some(&0)
        || ids("Gid:").get(1) == Some(&gid)
        || ids("Groups:").contains(&gid)
}

/// Writes the config atomically: a new file with mode 0600 next to it, flushed, then renamed
/// over the old one.
///
/// Unix: with a group, the file becomes `<writer>:<group>` mode 0640 so the service's user can
/// read it (the writer is root when `link` runs with sudo). Without one, a file that is already
/// there keeps its owner, group and group-read bit, so linking again keeps the service's
/// access. Ownership and mode are set on the open file before the rename, so the config
/// directory must stay writable by root only (the install script keeps `/etc/oceania-feeder`
/// `root:root` 0755 or 0750), or another user could swap files in it.
///
/// Windows: the new file is cut down to SYSTEM, Administrators and its owner (see
/// `make_private`), but its folder is the real guard, and the installer restricts that.
pub fn save_for_group(path: &Path, c: &Config, group: Option<Group>) -> io::Result<()> {
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_owned(),
        _ => PathBuf::from("."),
    };
    fs::create_dir_all(&dir)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "feeder.toml".into());
    let tmp = dir.join(format!(".{name}.tmp{}", std::process::id()));
    let _ = fs::remove_file(&tmp);
    let result = (|| {
        let mut f = new_private_file(&tmp)?;
        f.write_all(render(c).as_bytes())?;
        match group {
            Some(g) => give_to_group(&f, g)?,
            None => keep_owner(path, &f)?,
        }
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)?;
        sync_dir(&dir);
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn new_private_file(p: &Path) -> io::Result<File> {
    let mut o = OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let f = o.open(p)?;
    #[cfg(unix)]
    {
        // The umask can only remove bits; make sure of the exact mode.
        use std::os::unix::fs::PermissionsExt;
        f.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    // Before anything is written to it.
    #[cfg(windows)]
    make_private(p);
    Ok(f)
}

/// What `icacls` is asked to do to the new settings file on Windows: drop what it inherited
/// from its folder and leave SYSTEM (S-1-5-18), Administrators (S-1-5-32-544) and the file's
/// owner (S-1-3-4, "owner rights": whoever wrote it) with full control, nobody else with any.
#[cfg(any(windows, test))]
fn icacls_args(p: &Path) -> Vec<std::ffi::OsString> {
    let mut args = vec![p.as_os_str().to_owned()];
    args.extend(
        [
            "/inheritance:r",
            "/grant:r",
            "*S-1-5-18:F",
            "*S-1-5-32-544:F",
            "*S-1-3-4:F",
        ]
        .map(Into::into),
    );
    args
}

/// Windows: makes the new (still empty) settings file private with the system's own `icacls`,
/// so it doesn't depend on its folder's ACL alone. If `icacls` can't be run or fails, that is
/// logged and the file is written with the ACL it inherited.
#[cfg(windows)]
fn make_private(p: &Path) {
    use std::process::{Command, Stdio};
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let icacls = PathBuf::from(root).join("System32").join("icacls.exe");
    let done = Command::new(icacls)
        .args(icacls_args(p))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if !done.is_ok_and(|s| s.success()) {
        crate::log::problem(
            "config-acl",
            "Couldn't restrict the new settings file to SYSTEM and Administrators with icacls; it keeps the permissions of its folder.",
        );
    }
}

#[cfg(unix)]
fn give_to_group(f: &File, g: Group) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::os::unix::fs::fchown(f, None, Some(g.0)).map_err(|e| {
        io::Error::new(
            e.kind(),
            format!(
                "can't give the settings file to group {} ({e}); run it with sudo",
                g.0
            ),
        )
    })?;
    f.set_permissions(fs::Permissions::from_mode(0o640))
}

#[cfg(not(unix))]
fn give_to_group(_f: &File, _g: Group) -> io::Result<()> {
    Ok(())
}

/// Gives the new file the old one's owner and group, and its group-read bit when the group
/// was carried over (a non-root writer can't always do that; then the file stays private).
#[cfg(unix)]
fn keep_owner(old: &Path, f: &File) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let Ok(m) = fs::metadata(old) else {
        return Ok(());
    };
    // Only root may give a file away; for anyone else this may fail, harmlessly.
    let _ = std::os::unix::fs::fchown(f, Some(m.uid()), Some(m.gid()));
    if m.mode() & 0o040 != 0 && f.metadata()?.gid() == m.gid() {
        f.set_permissions(fs::Permissions::from_mode(0o640))?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn keep_owner(_old: &Path, _f: &File) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn sync_dir(dir: &Path) {
    if let Ok(d) = File::open(dir) {
        let _ = d.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_dir(_dir: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Windows ACL step names the file first, removes inheritance and grants only SYSTEM,
    /// Administrators and the owner, by SID (names differ with the system's language).
    #[test]
    fn the_windows_acl_is_system_administrators_and_owner_only() {
        let args = icacls_args(Path::new("C:\\ProgramData\\x y\\.feeder.toml.tmp1"));
        let args: Vec<&str> = args.iter().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(
            args,
            [
                "C:\\ProgramData\\x y\\.feeder.toml.tmp1",
                "/inheritance:r",
                "/grant:r",
                "*S-1-5-18:F",
                "*S-1-5-32-544:F",
                "*S-1-3-4:F",
            ]
        );
    }
}
