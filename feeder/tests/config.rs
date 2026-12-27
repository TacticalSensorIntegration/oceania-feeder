//! The settings file: defaults, checks, errors that never quote it, and atomic private writes.

use oceania_feeder::config::{self, Config, ConfigError, DEFAULT_PORTS, Server, Token};

const TOKEN: &str = "adsbfeed_SECRETsecretSECRETsecretSECRETsecretSECRET0";

#[test]
fn the_defaults() {
    let c = Config::default();
    assert_eq!(c.server.to_string(), "feed.oceania.watch");
    assert_eq!(c.server.port(), 443);
    #[cfg(windows)]
    assert_eq!(DEFAULT_PORTS, (30104, 30147));
    #[cfg(not(windows))]
    assert_eq!(DEFAULT_PORTS, (30604, 30647));
    assert_eq!((c.beast_port, c.mlat_port), DEFAULT_PORTS);
    #[cfg(not(windows))]
    assert_eq!(
        config::default_path().to_str(),
        Some("/etc/oceania-feeder/feeder.toml")
    );
}

#[test]
fn parses_all_keys() {
    let c = config::parse(&format!(
        "server = \"https://Feed.Example.net:8443/\"\ntoken = \"{TOKEN}\"\nuuid = \"0b9f3a4e-1c2d-4e5f-8a9b-0c1d2e3f4a5b\"\nbeast_port = 31004\nmlat_port = 31047\n"
    ))
    .unwrap();
    assert_eq!(c.server.host(), "feed.example.net");
    assert_eq!(c.server.port(), 8443);
    assert_eq!(c.token.unwrap().expose(), TOKEN);
    assert_eq!((c.beast_port, c.mlat_port), (31004, 31047));
}

#[test]
fn servers_are_host_names_only() {
    for bad in [
        "", "http://x", "a b", "x:0", "x:99999", "-x.com", "x/y", "user@x",
    ] {
        assert!(bad.parse::<Server>().is_err(), "{bad}");
    }
    for good in [
        "feed.oceania.watch",
        "localhost:4443",
        "wss://feed.oceania.watch",
        "10.0.0.1",
    ] {
        assert!(good.parse::<Server>().is_ok(), "{good}");
    }
}

#[test]
fn errors_name_the_line_but_never_the_token() {
    let cases = [
        format!("token = {TOKEN}\n"),                             // unquoted
        format!("server = \"x\"\ntoken = \"{}\"\n", &TOKEN[1..]), // not a feeder token
        format!("token = \"{TOKEN}\"\ntoken = \"{TOKEN}\"\n"),
        format!("beast_port = \"{TOKEN}\"\n"),
    ];
    for text in cases {
        let (line, words) = config::parse(&text).unwrap_err();
        assert!(line.is_some(), "{text}: {words}");
        assert!(!words.contains(&TOKEN[9..20]), "{words}");
        let e = ConfigError::Invalid {
            path: "/x/feeder.toml".into(),
            line,
            problem: words,
        };
        assert!(e.to_string().contains("line"), "{e}");
    }
}

#[test]
fn token_debug_and_display_show_only_its_start() {
    let t = Token::parse(TOKEN).unwrap();
    assert_eq!(format!("{t}"), "adsbfeed_SEC…");
    assert_eq!(format!("{t:?}"), "adsbfeed_SEC…");
    let c = Config {
        token: Some(t),
        ..Config::default()
    };
    assert!(!format!("{c:?}").contains(&TOKEN[12..]));
    for bad in [
        "adsbfeed_",
        "token",
        "adsbfeed_a b",
        &format!("adsbfeed_{}", "x".repeat(200)),
    ] {
        assert!(Token::parse(bad).is_none(), "{bad}");
    }
}

#[test]
fn save_is_atomic_private_and_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sub").join("feeder.toml");
    let c = Config {
        token: Some(Token::parse(TOKEN).unwrap()),
        uuid: Some("0b9f3a4e-1c2d-4e5f-8a9b-0c1d2e3f4a5b".parse().unwrap()),
        beast_port: 31000,
        ..Config::default()
    };
    config::save(&path, &c).unwrap();
    assert_eq!(config::load(&path).unwrap(), c);
    // Overwrite: still one file, still private.
    config::save(
        &path,
        &Config {
            beast_port: DEFAULT_PORTS.0,
            ..c.clone()
        },
    )
    .unwrap();
    let names: Vec<_> = std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names, ["feeder.toml"]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        !text.contains("beast_port"),
        "default ports are not written: {text}"
    );
}

#[test]
fn a_missing_file_is_not_linked_and_load_or_default_gives_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("feeder.toml");
    assert!(matches!(config::load(&p), Err(ConfigError::Missing(_))));
    assert_eq!(config::load_or_default(&p).unwrap(), Config::default());
    assert!(
        ConfigError::Missing(p)
            .to_string()
            .contains("oceania-feeder link")
    );
}

#[test]
fn unknown_keys_are_a_warning_not_a_refusal() {
    let (c, warnings) = config::parse_with_warnings(&format!(
        "server = \"x.example\"\ntokne = \"{TOKEN}\"\nfuture = 1\n"
    ))
    .unwrap();
    assert_eq!(c.server.host(), "x.example");
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    assert!(
        warnings[0].contains("`tokne`") && warnings[0].contains("line 2"),
        "{warnings:?}"
    );
    assert!(
        warnings.iter().all(|w| !w.contains(&TOKEN[9..20])),
        "{warnings:?}"
    );
}

/// What `id <option>` prints.
#[cfg(unix)]
fn id(option: &str) -> String {
    let out = std::process::Command::new("id")
        .arg(option)
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

#[cfg(unix)]
#[test]
fn group_readable_config_for_the_service() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("feeder.toml");
    let (group, gid): (_, u32) = (id("-gn"), id("-g").parse().unwrap());
    let c = Config {
        token: Some(Token::parse(TOKEN).unwrap()),
        ..Config::default()
    };
    let g = config::resolve_group(&group).unwrap();
    config::save_for_group(&path, &c, Some(g)).unwrap();
    let m = std::fs::metadata(&path).unwrap();
    assert_eq!(m.permissions().mode() & 0o777, 0o640);
    assert_eq!(m.gid(), gid);
    // Linking again without --config-group keeps the service's access.
    config::save(&path, &c).unwrap();
    let m = std::fs::metadata(&path).unwrap();
    assert_eq!(m.permissions().mode() & 0o777, 0o640, "group-read kept");
    assert_eq!(m.gid(), gid);
    // A private file stays private.
    let p2 = dir.path().join("private.toml");
    config::save(&p2, &c).unwrap();
    config::save(&p2, &c).unwrap();
    assert_eq!(
        std::fs::metadata(&p2).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[cfg(unix)]
#[test]
fn a_group_that_cannot_be_used_is_refused_by_name() {
    let e = config::resolve_group("no-such-group-xyz").unwrap_err();
    assert!(
        e.to_string().contains("no group named no-such-group-xyz"),
        "{e}"
    );
    // Not root, and not a member of `root`: chown to it would fail later, so refuse now.
    if id("-u") != "0" && !id("-Gn").split_whitespace().any(|g| g == "root") {
        let e = config::resolve_group("root").unwrap_err();
        assert!(e.to_string().contains("sudo"), "{e}");
    }
}

#[test]
fn link_port_is_off_on_linux_unless_set_and_zero_turns_it_off() {
    let default = if cfg!(windows) { Some(30148) } else { None };
    assert_eq!(config::DEFAULT_LINK_PORT, default);
    assert_eq!(config::parse("").unwrap().link_port, default);
    assert_eq!(
        config::parse("link_port = 30148\n").unwrap().link_port,
        Some(30148)
    );
    assert_eq!(config::parse("link_port = 0\n").unwrap().link_port, None);
    assert!(config::parse("link_port = \"x\"\n").is_err());
    // Known: no warning; and it survives a save.
    let (_, warnings) = config::parse_with_warnings("link_port = 4000\n").unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    for port in [Some(4000), None, Some(30148)] {
        let c = Config {
            link_port: port,
            map_port: None,
            ..Config::default()
        };
        assert_eq!(config::parse(&config::render(&c)).unwrap(), c);
    }
    assert!(!config::render(&Config::default()).contains("link_port"));
}

#[test]
fn map_port_is_on_by_default_on_linux_and_survives_a_rewrite() {
    let default = if cfg!(windows) { None } else { Some(8504) };
    assert_eq!(config::parse("").unwrap().map_port, default);
    assert_eq!(config::parse("map_port = 0\n").unwrap().map_port, None);
    // `oceania-feeder link` writes the file again: a port, or the map turned off, stays as it was
    for (text, want) in [("map_port = 9000\n", Some(9000)), ("map_port = 0\n", None)] {
        let c = config::parse(text).unwrap();
        assert_eq!(c.map_port, want);
        assert_eq!(config::parse(&config::render(&c)).unwrap().map_port, want);
    }
    assert!(!config::render(&Config::default()).contains("map_port"));
    let (_, warnings) = config::parse_with_warnings("map_port = 9000\n").unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
}
