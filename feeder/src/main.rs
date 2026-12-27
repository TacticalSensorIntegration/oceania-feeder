//! The `oceania-feeder` program: one subcommand for each job (`oceania-feeder --help` lists them).
#![forbid(unsafe_code)]

use std::{path::PathBuf, process::ExitCode};

use clap::{Args as ClapArgs, Parser, Subcommand};
use oceania_feeder::{
    backoff::Timing,
    config, link, link_api, log, post,
    status::{self, Shared},
    tls::Tls,
    tunnel,
};

#[derive(Parser)]
#[command(
    name = "oceania-feeder",
    version,
    about = "Sends what this receiver hears (aircraft, ships, drones) to feed.oceania.watch over a secure connection."
)]
struct Cli {
    /// The settings file [default: /etc/oceania-feeder/feeder.toml on Linux,
    /// %ProgramData%\Oceania Feeder\helper\helper.toml on Windows]
    #[arg(long, global = true, value_name = "PATH")]
    config: Option<PathBuf>,
    /// Where the status file (and on Windows link.ini) is kept [default: /var/lib/oceania-feeder
    /// on Linux, `state` in the settings file's folder on Windows]
    #[arg(long, global = true, value_name = "DIR")]
    state_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Listen on 127.0.0.1 and carry the local streams to the server (the service runs this).
    Run {
        /// Where to keep link.ini, which says whether this PC is linked (never the token)
        /// [default: link.ini in --state-dir]
        #[cfg(windows)]
        #[arg(long, value_name = "PATH")]
        link_ini: Option<PathBuf>,
    },
    /// Be one of the feeder's two Windows services, which keep its programs running.
    #[cfg(windows)]
    Service {
        #[arg(value_enum)]
        role: ServiceRole,
        /// Print what the service would run with the settings as they are, and end.
        #[arg(long)]
        show: bool,
    },
    /// Link this receiver to an account: shows a link and a code to approve it on the website.
    Link(LinkArgs),
    /// Send DJI DroneID from an ANTSDR E200 to the server (its service runs this).
    Drones {
        /// The ANTSDR's address: only it is listened to.
        #[arg(long, value_name = "IP")]
        antsdr: std::net::IpAddr,
        /// The port the ANTSDR sends to, TCP and UDP.
        #[arg(long, default_value_t = oceania_feeder::drones::DEFAULT_PORT)]
        port: u16,
        /// Mark everything as simulated (for testing with rid_sim.py --antsdr-lines): the server
        /// shows it as such and leaves it out of its statistics.
        #[arg(long)]
        sim: bool,
    },
    /// Send Remote ID that this computer's own Bluetooth hears to the server (its service runs this).
    /// Listen-only: Bluetooth stays as it is for everything else.
    Rid {
        /// Print what is heard instead of sending it (needs no link).
        #[arg(long)]
        print: bool,
    },
    /// Read an aircraft receiver on a serial port (an Aerobits Aero Pro) and serve its messages as
    /// Beast on 127.0.0.1, for the feeder's readsb (its service runs this).
    Aircraft {
        /// The receiver's serial port, as for `ais`.
        #[arg(long, value_name = "PORT")]
        serial: String,
        /// The port to serve on, on 127.0.0.1 only.
        #[arg(long, default_value_t = oceania_feeder::aero::DEFAULT_LISTEN)]
        listen: u16,
    },
    /// Listen to a serial port and print what is on it: aerobits, aircraft, ais or nothing.
    /// Sends nothing to it. Takes up to 15 seconds; the port must be free.
    SerialCheck {
        #[arg(long, value_name = "PORT")]
        serial: String,
    },
    /// Send AIS from a serial receiver (a dAISy), an RTL-SDR dongle (through AIS-catcher) or both
    /// to the server (its service runs this).
    Ais {
        /// The receiver's serial port: /dev/ttyACM0 or /dev/serial/by-id/... on Linux, COM3 on Windows.
        #[arg(long, value_name = "PORT", required_unless_present = "udp")]
        serial: Option<String>,
        /// Take AIS sentences on this UDP port, on 127.0.0.1 only (AIS-catcher's output).
        #[arg(long, value_name = "PORT")]
        udp: Option<u16>,
        /// Its speed. The dAISy sends at 38400; 8 data bits, no parity, 1 stop bit.
        #[arg(long, default_value_t = oceania_feeder::ais::DEFAULT_BAUD)]
        baud: u32,
    },
    /// Check a dAISy AIS receiver: it sends its test message once and goes back to receiving.
    /// Nothing is sent to the server. Stop the AIS service first: one program at a time.
    AisTest {
        /// The dAISy's serial port, as for `ais`.
        #[arg(long, value_name = "PORT")]
        serial: String,
        #[arg(long, default_value_t = oceania_feeder::ais::DEFAULT_BAUD)]
        baud: u32,
    },
    /// Take part in MLAT: send the server the raw messages it asks for, with their exact times (its
    /// service runs this).
    Mlat {
        /// The receiver's Beast output.
        #[arg(long, value_name = "HOST:PORT")]
        input: String,
        #[arg(long, value_name = "HOST:PORT")]
        server: String,
        #[arg(long, value_name = "NAME")]
        user: String,
        #[arg(long)]
        uuid: String,
        /// The antenna's position, in degrees and in metres above the ellipsoid. feed.oceania.watch puts in
        /// the one set on the website.
        #[arg(long, allow_negative_numbers = true)]
        lat: f64,
        #[arg(long, allow_negative_numbers = true)]
        lon: f64,
        #[arg(long, allow_negative_numbers = true)]
        alt: f64,
        /// Keep how the server sees this receiver in this file (JSON).
        #[arg(long, value_name = "PATH")]
        stats: Option<PathBuf>,
        /// Seconds between two lines about it in the log.
        #[arg(long, default_value_t = 900, value_parser = clap::value_parser!(u64).range(1..))]
        log_every: u64,
    },
    /// Show what is connected.
    Status {
        /// Print the status file as JSON.
        #[arg(long)]
        json: bool,
    },
}

#[cfg(windows)]
#[derive(Clone, Copy, clap::ValueEnum)]
enum ServiceRole {
    /// readsb, MLAT and the receivers.
    Feeder,
    /// The parts that need the feeder's token.
    Helper,
}

#[derive(ClapArgs)]
struct LinkArgs {
    /// Feed server [default: from the settings file, else feed.oceania.watch]
    #[arg(long, value_name = "HOST")]
    server: Option<String>,
    /// Give the written settings file to this group with mode 0640, so the service's user can
    /// read it (the owner stays the user running link, normally root).
    #[cfg(not(windows))]
    #[arg(long, value_name = "GROUP")]
    config_group: Option<String>,
    /// Keep the feeder this computer is linked as, with a new sign-in: the page offers Replace
    /// for it.
    #[arg(long)]
    replace: bool,
}

fn main() -> ExitCode {
    log::install_panic_hook();
    let cli = Cli::parse();
    let config_path = cli.config.unwrap_or_else(config::default_path);
    let state_dir = cli
        .state_dir
        .unwrap_or_else(|| status::default_state_dir(&config_path));
    match cli.command {
        #[cfg(windows)]
        Command::Run { link_ini } => {
            let ini = link_ini.unwrap_or_else(|| link_api::link_ini_path(&state_dir));
            run(config_path, state_dir, Some(ini))
        }
        #[cfg(not(windows))]
        Command::Run {} => run(config_path, state_dir, None),
        #[cfg(windows)]
        Command::Service { role, show } => service_cmd(role, show),
        Command::Link(a) => link_cmd(config_path, a),
        Command::Status { json } => status_cmd(&config_path, &state_dir, json),
        Command::Rid { print } => rid_cmd(&config_path, print),
        Command::Drones { antsdr, port, sim } => drones_cmd(&config_path, antsdr, port, sim),
        Command::Ais { serial, udp, baud } => ais_cmd(&config_path, serial, udp, baud),
        Command::Aircraft { serial, listen } => aircraft_cmd(&serial, listen),
        Command::Mlat {
            input,
            server,
            user,
            uuid,
            lat,
            lon,
            alt,
            stats,
            log_every,
        } => {
            runtime().block_on(oceania_feeder::mlat::run(oceania_feeder::mlat::Options {
                input,
                server,
                user,
                uuid,
                lat,
                lon,
                alt,
                stats,
                log_every: std::time::Duration::from_secs(log_every),
            }));
            ExitCode::FAILURE
        }
        Command::SerialCheck { serial } => serial_check_cmd(&serial),
        Command::AisTest { serial, baud } => match oceania_feeder::ais::test_daisy(&serial, baud) {
            Ok(version) => {
                println!("ok: {version} on {serial} sent its test message and is receiving again");
                ExitCode::SUCCESS
            }
            Err(e) => {
                println!("failed: {e}");
                ExitCode::FAILURE
            }
        },
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("the async runtime starts")
}

#[cfg(windows)]
fn service_cmd(role: ServiceRole, show: bool) -> ExitCode {
    use oceania_feeder::feeder::{Paths, Plan, Role, plans};
    let role = match role {
        ServiceRole::Feeder => Role::Feeder,
        ServiceRole::Helper => Role::Helper,
    };
    let done = if show {
        Paths::installed().map_err(|e| e.to_string()).map(|p| {
            for (name, plan) in plans(role, &p) {
                match plan {
                    Plan::Run { cmd, note } => {
                        println!("{name}: {cmd}");
                        if let Some(n) = note {
                            println!("{name}: note: {n}");
                        }
                    }
                    Plan::Off(why) => println!("{name}: not starting: {why}"),
                    Plan::Bad(why) => println!("{name}: can't start: {why}"),
                }
            }
        })
    } else {
        oceania_feeder::winsvc::run(role)
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn run(config_path: PathBuf, state_dir: PathBuf, link_ini: Option<PathBuf>) -> ExitCode {
    let cfg = config::load_or_default(&config_path).unwrap_or_default();
    let status = Shared::new(&config_path, cfg.beast_port, cfg.mlat_port);
    // The tray's page is the only origin the link endpoint accepts.
    let tray_port = std::env::var("FEEDER_MAP_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(link_api::TRAY_PORT);
    runtime().block_on(tunnel::run(tunnel::Options {
        config_path,
        state_dir,
        tls: Tls::webpki(),
        timing: Timing::REAL,
        status,
        link_ini,
        link_api: link_api::Options::for_tray_port(tray_port),
        map: oceania_feeder::map::Paths::default(),
    }));
    // `run` never returns.
    ExitCode::FAILURE
}

fn aircraft_cmd(serial: &str, listen: u16) -> ExitCode {
    use oceania_feeder::aero;
    let clients = aero::Clients::default();
    if let Err(e) = aero::serve(listen, clients.clone()) {
        eprintln!("aircraft: can't serve on 127.0.0.1:{listen} ({e})");
        return ExitCode::FAILURE;
    }
    aero::read_port(serial, &clients);
    ExitCode::FAILURE
}

fn serial_check_cmd(serial: &str) -> ExitCode {
    use oceania_feeder::aero::{self, Kind};
    match aero::identify(serial, &aero::all_speeds()) {
        Ok(k) => {
            println!(
                "{}",
                match k {
                    Some((Kind::Aerobits, _)) => "aerobits".to_owned(),
                    Some((Kind::Beast | Kind::Hex, _)) => "aircraft".to_owned(),
                    Some((Kind::Ais, baud)) => format!("ais {baud}"),
                    None => "nothing".to_owned(),
                }
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn ais_cmd(
    config_path: &std::path::Path,
    serial: Option<String>,
    udp: Option<u16>,
    baud: u32,
) -> ExitCode {
    use oceania_feeder::ais;
    if serial
        .as_ref()
        .is_some_and(|s| s.is_empty() || s.len() > 200)
        || !(1200..=921_600).contains(&baud)
    {
        eprintln!("ais: give the receiver's port (--serial) and a speed from 1200 to 921600");
        return ExitCode::FAILURE;
    }
    // Until this receiver is linked there is nowhere to send.
    post::wait_for_link(config_path, "ais");
    let q = ais::Queue::default();
    if let Some(port) = udp {
        let q = q.clone();
        match std::net::UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, port)) {
            Ok(s) => {
                eprintln!("ais: taking the dongle's sentences on 127.0.0.1:{port}");
                std::thread::Builder::new()
                    .name("ais-udp".into())
                    .spawn(move || ais::read_udp(s, q))
                    .expect("the UDP reader starts");
            }
            Err(e) => {
                eprintln!("ais: can't listen on 127.0.0.1:{port} ({e})");
                return ExitCode::FAILURE;
            }
        }
    }
    if let Some(serial) = serial {
        let q = q.clone();
        std::thread::Builder::new()
            .name("ais-serial".into())
            .spawn(move || ais::read_port(serial, baud, q))
            .expect("the serial reader starts");
    }
    runtime().block_on(post::run(
        config_path.to_owned(),
        Tls::webpki(),
        ais::posts(q),
    ));
    ExitCode::FAILURE
}

fn rid_cmd(config_path: &std::path::Path, print: bool) -> ExitCode {
    use oceania_feeder::drones;
    if !print {
        post::wait_for_link(config_path, "rid");
    }
    let q = drones::Queue::default();
    runtime().block_on(async {
        let post = async {
            if !print {
                let posts = drones::posts(drones::Receiver::Own, q.clone());
                post::run(config_path.to_owned(), Tls::webpki(), posts).await;
                return;
            }
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                for v in q.drain() {
                    println!("{v}");
                }
            }
        };
        let listen = async {
            #[cfg(target_os = "linux")]
            loop {
                if let Err(why) = oceania_feeder::rid::bluez::listen(&q).await {
                    log::problem(
                        "rid:listen",
                        &format!("rid: {why}; trying again in 30 seconds"),
                    );
                }
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            }
            #[cfg(windows)]
            {
                // its own thread: the runtime would wait for a blocking task for ever on ending
                let q = q.clone();
                let (ended, end) = tokio::sync::oneshot::channel::<()>();
                std::thread::Builder::new()
                    .name("rid-listen".into())
                    .spawn(move || {
                        oceania_feeder::rid::win::listen(q);
                        drop(ended);
                    })
                    .expect("the listener starts");
                let _ = end.await;
            }
            #[cfg(not(any(target_os = "linux", windows)))]
            {
                eprintln!("rid: not on this system");
            }
        };
        tokio::select! {
            () = post => {}
            () = listen => {}
        }
    });
    ExitCode::FAILURE
}

fn drones_cmd(
    config_path: &std::path::Path,
    antsdr: std::net::IpAddr,
    port: u16,
    sim: bool,
) -> ExitCode {
    use oceania_feeder::drones;
    post::wait_for_link(config_path, "drones");
    let bind = std::net::SocketAddr::new(std::net::Ipv4Addr::UNSPECIFIED.into(), port);
    let q = drones::Queue::default();
    eprintln!("drones: listening on port {port} (TCP and UDP) for the ANTSDR at {antsdr}");
    runtime().block_on(async {
        let tcp = drones::listen_tcp(bind, antsdr, q.clone());
        let udp = drones::listen_udp(bind, antsdr, q.clone());
        let receiver = if sim {
            drones::Receiver::Sim
        } else {
            drones::Receiver::Antsdr
        };
        let post = post::run(
            config_path.to_owned(),
            Tls::webpki(),
            drones::posts(receiver, q.clone()),
        );
        tokio::select! {
            r = tcp => eprintln!("drones: TCP listener stopped: {r:?}"),
            r = udp => eprintln!("drones: UDP listener stopped: {r:?}"),
            () = post => {}
        }
    });
    ExitCode::FAILURE
}

fn link_cmd(config_path: PathBuf, a: LinkArgs) -> ExitCode {
    let args = link::Args {
        config_path,
        server: a.server,
        replace: a.replace,
        #[cfg(not(windows))]
        config_group: a.config_group,
        #[cfg(windows)]
        config_group: None,
        timing: link::Timing::REAL,
    };
    let stop = async {
        // Without a Ctrl-C handler the default (ending the process) still changes nothing.
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    match runtime().block_on(link::link(args, &Tls::webpki(), &mut link::Terminal, stop)) {
        Ok(_) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{}", log::redact(&e.to_string()));
            ExitCode::FAILURE
        }
    }
}

fn status_cmd(config_path: &std::path::Path, state_dir: &std::path::Path, json: bool) -> ExitCode {
    let path = status::status_path(state_dir);
    match status::read(&path) {
        Ok(s) if json => {
            println!("{}", serde_json::to_string_pretty(&s).unwrap_or_default());
            ExitCode::SUCCESS
        }
        Ok(s) => {
            print!("{}", status::render(&s, status::unix_now()));
            ExitCode::SUCCESS
        }
        Err(e) => {
            let why = if e.kind() == std::io::ErrorKind::NotFound {
                "there is none yet: oceania-feeder has not run with these settings, or is not running"
                    .to_owned()
            } else if e.kind() == std::io::ErrorKind::PermissionDenied {
                "permission denied (run it with sudo, or add yourself to the service's group)"
                    .to_owned()
            } else {
                log::redact(&e.to_string())
            };
            eprintln!("Can't read the status file {}: {why}.", path.display());
            match config::load(config_path) {
                Ok(c) if c.token.is_some() => eprintln!(
                    "The settings in {} are linked to feeder {}.",
                    config_path.display(),
                    c.uuid.map(|u| u.to_string()).unwrap_or_else(|| "?".into())
                ),
                Ok(_) => eprintln!("Not linked yet: run `oceania-feeder link`."),
                Err(e) => eprintln!("{e}"),
            }
            ExitCode::FAILURE
        }
    }
}
