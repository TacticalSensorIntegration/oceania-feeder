//! What each Windows service runs, worked out from the settings files.

use std::{fs, path::Path};

use oceania_feeder::feeder::{Paths, Plan, Role, plans};
use tempfile::TempDir;

const OWN: &str = "11111111-2222-3333-4444-555555555555";
const LINK: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
const TAIL: &str =
    "--net-beast-reduce-optimize-for-mlat --net-bind-address 127.0.0.1 --net-bo-port 30005";

struct Pc(TempDir);

impl Pc {
    /// A PC with these lines in feeder.ini.
    fn new(ini: &str) -> Pc {
        let pc = Pc::bare();
        pc.write("feeder.ini", &format!("[feeder]\r\n{ini}\r\n"));
        pc
    }
    fn bare() -> Pc {
        let pc = Pc(TempDir::new().unwrap());
        fs::create_dir_all(pc.0.path().join("data/helper")).unwrap();
        fs::create_dir_all(pc.0.path().join("data/state")).unwrap();
        pc
    }
    /// ... that feeds a server of its owner's own.
    fn own(more: &str) -> Pc {
        Pc::new(&format!("host=192.0.2.10\nport=30004\nuuid={OWN}\n{more}"))
    }
    fn write(&self, name: &str, text: &str) {
        fs::write(self.0.path().join("data").join(name), text).unwrap();
    }
    fn position(self, text: &str) -> Pc {
        self.write("position.ini", &format!("[position]\n{text}\n"));
        self
    }
    fn link(self, text: &str) -> Pc {
        self.write("state/link.ini", text);
        self
    }
    fn linked(self) -> Pc {
        self.link(&format!("linked=1\r\nuuid={LINK}\r\n"))
    }
    fn paths(&self) -> Paths {
        Paths {
            app: self.0.path().join("app"),
            data: self.0.path().join("data"),
        }
    }
    fn plan(&self, name: &str) -> Plan {
        [Role::Feeder, Role::Helper]
            .into_iter()
            .flat_map(|r| plans(r, &self.paths()))
            .find(|(n, _)| *n == name)
            .unwrap()
            .1
    }
    /// The arguments, with this PC's folders as `APP` and `DATA`.
    #[track_caller]
    fn args(&self, name: &str) -> String {
        match self.plan(name) {
            Plan::Run { cmd, .. } => self.short(&cmd.args.join(" ")),
            p => panic!("{name}: {p:?}"),
        }
    }
    fn short(&self, s: &str) -> String {
        let p = self.paths();
        let show = |p: &Path| p.display().to_string();
        s.replace(&show(&p.app), "APP")
            .replace(&show(&p.data), "DATA")
            .replace('\\', "/")
    }
    #[track_caller]
    fn note(&self, name: &str) -> String {
        match self.plan(name) {
            Plan::Run { note, .. } => note.unwrap_or_default(),
            p => panic!("{name}: {p:?}"),
        }
    }
    #[track_caller]
    fn off(&self, name: &str) -> String {
        match self.plan(name) {
            Plan::Off(why) => why,
            p => panic!("{name}: {p:?}"),
        }
    }
    #[track_caller]
    fn bad(&self, name: &str) -> String {
        match self.plan(name) {
            Plan::Bad(why) => why,
            p => panic!("{name}: {p:?}"),
        }
    }
}

fn own_readsb(extra: &str) -> String {
    format!(
        "--device-type rtlsdr --gain auto --net --quiet --net-connector 192.0.2.10,30004,beast_reduce_plus_out,uuid={OWN}{extra} {TAIL} --write-json DATA/run --write-json-every 1 --stats-every 300"
    )
}

#[test]
fn each_service_has_its_own_parts() {
    let pc = Pc::new("");
    let names = |r| {
        plans(r, &pc.paths())
            .into_iter()
            .map(|(n, _)| n)
            .collect::<Vec<_>>()
    };
    // The names are those of the log files, which the tray reads.
    assert_eq!(
        names(Role::Feeder),
        ["feeder", "mlat", "aircraft", "aisradio"]
    );
    assert_eq!(names(Role::Helper), ["helper", "ais", "rid", "drones"]);
}

#[test]
fn readsb_feeds_a_server_of_the_owners_own() {
    assert_eq!(Pc::own("gain=auto").args("feeder"), own_readsb(""));
    assert_eq!(
        Pc::own("").args("feeder"),
        own_readsb(""),
        "gain defaults to auto"
    );
    assert!(Pc::own("gain=38.6").args("feeder").contains("--gain 38.6 "));
    assert_eq!(
        Pc::own("").link("linked=0\r\n").args("feeder"),
        own_readsb("")
    );
    match Pc::own("").plan("feeder") {
        Plan::Run { cmd, .. } => assert!(cmd.program.ends_with("app/readsb.exe")),
        p => panic!("{p:?}"),
    }
}

#[test]
fn readsb_position() {
    let at = " --lat -33.9 --lon 151.2";
    assert_eq!(
        Pc::own("lat=-33.9\nlon=151.2").args("feeder"),
        own_readsb(at)
    );
    let pos = "lat=-33.9\nlon=151.2\nalt=600";
    assert_eq!(Pc::own("").position(pos).args("feeder"), own_readsb(at));
    assert_eq!(
        Pc::own("lat=1\nlon=2").position(pos).args("feeder"),
        own_readsb(at)
    );
    assert_eq!(
        Pc::own("lat=1").args("feeder"),
        own_readsb(""),
        "both or neither"
    );
    // Any user of the PC may write position.ini: nothing but the position is taken from it.
    let other = "host=evil.example\nport=1\nuuid=x\ngain=1\nreceiver=none";
    assert_eq!(Pc::own("").position(other).args("feeder"), own_readsb(""));
    for bad in [
        "abc",
        "12a",
        "--",
        "1e5",
        "-",
        "3:4",
        "host.example",
        "1&calc",
        "1;calc",
        "nan",
        "inf",
        "1.2.3",
        ".",
    ] {
        let ini = format!("lat={bad}\nlon=151.2");
        assert!(
            Pc::own(&ini).bad("feeder").contains("lat is not a number"),
            "{bad}"
        );
        assert!(
            Pc::own("")
                .position(&ini)
                .bad("feeder")
                .contains("lat is not a number"),
            "{bad}"
        );
    }
    assert!(
        Pc::own("lat=1\nlon=x1")
            .bad("feeder")
            .contains("lon is not a number")
    );
}

#[test]
fn readsb_when_linked_sends_to_oceania_feeder() {
    let want = format!(
        "--device-type rtlsdr --gain auto --net --quiet --net-connector 127.0.0.1,30104,beast_reduce_plus_out,uuid={LINK} --net-connector-delay 5 {TAIL} --write-json DATA/run --write-json-every 1 --stats-every 300"
    );
    assert_eq!(Pc::own("").linked().args("feeder"), want);
    assert_eq!(Pc::new("host=\nport=30004").linked().args("feeder"), want);
    assert_eq!(
        Pc::new("").linked().args("feeder"),
        want,
        "no host, port or uuid needed"
    );
    assert_eq!(Pc::own("").linked().note("feeder"), "");
    assert!(
        Pc::own("lat=1\nlon=2")
            .linked()
            .args("feeder")
            .contains("--net-connector-delay 5 --lat 1 --lon 2 ")
    );
}

#[test]
fn a_new_install_receives_and_sends_nowhere() {
    let pc = Pc::new(&format!("host=\nport=30004\nuuid={OWN}\ngain=auto"));
    assert!(!pc.args("feeder").contains("net-connector"));
    assert!(
        pc.note("feeder")
            .contains("not linked to oceania.watch yet")
    );
    let why = pc.off("mlat");
    assert!(
        why.contains("not linked to oceania.watch yet") && why.contains("Account"),
        "{why}"
    );
}

#[test]
fn a_link_ini_that_cannot_be_used_counts_as_not_linked_and_says_why() {
    for (text, why) in [
        ("linked=1\r\n", "without a uuid"),
        ("linked=1\r\nuuid=aaaaaaaa-bbbb-4ccc-8ddd\r\n", "not a UUID"),
        (
            "linked=1\r\nuuid=aaaaaaaa-bbbb-4ccc-8ddd-eeeee&calc;x\r\n",
            "not a UUID",
        ),
        (
            "linked=1\r\nuuid=evil.example,30004,beast_reduce_plus\r\n",
            "not a UUID",
        ),
        (
            "linked=1\r\nuuid=aaaaaaaabbbb-4ccc-8ddd-eeeeeeeeeeee-\r\n",
            "not a UUID",
        ),
        (
            "linked=1\r\nuuid=aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeeeff\r\n",
            "not a UUID",
        ),
        (
            "uuid=aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee\r\n",
            "no linked=",
        ),
        (
            "linked=yes\r\nuuid=aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee\r\n",
            "no linked=",
        ),
        ("", "no linked="),
        ("\x01\x02 linked \0\r\n==\r\n", "no linked="),
    ] {
        let pc = Pc::own("lat=1\nlon=2\nalt=3").link(text);
        assert_eq!(
            pc.args("feeder"),
            own_readsb(" --lat 1 --lon 2"),
            "{text:?}"
        );
        assert!(
            pc.args("mlat").contains("--server 192.0.2.10:40147 "),
            "{text:?}"
        );
        for part in ["feeder", "mlat"] {
            let note = pc.note(part);
            assert!(
                note.contains("link.ini can't be used") && note.contains(why),
                "{text:?}: {note}"
            );
        }
    }
}

#[test]
fn feeder_ini_takes_spaces_comments_and_any_case() {
    let pc = Pc::bare();
    pc.write(
        "feeder.ini",
        &format!(
            "[feeder]\r\n\r\nHost = 192.0.2.10\r\n; port=1\r\nport = 30004\r\nuuid = {OWN}\r\n"
        ),
    );
    assert_eq!(pc.args("feeder"), own_readsb(""));
    let bare = Pc::bare();
    for part in ["feeder", "mlat"] {
        assert!(bare.bad(part).contains("feeder.ini"), "names the file");
    }
}

#[test]
fn bad_values_never_reach_a_command_line() {
    let refuse = |ini: &str, part: &str, word: &str| {
        let why = Pc::new(ini).bad(part);
        assert!(why.contains(word), "{ini}: {why}");
        assert!(!why.contains("calc"), "the value isn't repeated: {why}");
    };
    refuse(
        &format!("host=evil.example&calc\nport=30004\nuuid={OWN}"),
        "feeder",
        "host",
    );
    refuse(
        &format!("host=a,b\nport=30004\nuuid={OWN}"),
        "feeder",
        "host",
    );
    refuse("host=192.0.2.10\nport=30004", "feeder", "uuid");
    refuse(&format!("host=192.0.2.10\nuuid={OWN}"), "feeder", "port");
    refuse("gain=1&calc", "feeder", "gain");
    refuse("dongle=A&calc", "feeder", "dongle");
    for d in ["A&calc", "A;B", "A\"B", "A%B", "A:B"] {
        refuse(&format!("ais_dongle={d}"), "aisradio", "ais_dongle");
    }
    for p in [
        "COM3&calc",
        "COM0",
        "LPT1",
        "\\\\.\\COM3",
        "COM1234",
        "COM3#x",
        "COM#",
        "COM",
        "é",
    ] {
        refuse(&format!("ais_port={p}"), "ais", "ais_port");
        refuse(&format!("aircraft_port={p}"), "aircraft", "aircraft_port");
    }
    for b in ["38400&calc", "960", "0", "0960", "1234567"] {
        refuse(&format!("ais_port=COM3\nais_baud={b}"), "ais", "ais_baud");
    }
}

#[test]
fn which_receiver_readsb_uses() {
    let args = |ini: &str| Pc::new(ini).args("feeder");
    assert!(
        args("dongle=00001090")
            .starts_with("--device-type rtlsdr --device 00001090 --gain auto --net ")
    );
    let both = args("aircraft_port=COM7");
    assert!(
        both.starts_with("--device-type rtlsdr --gain auto ")
            && both.contains("--net-connector 127.0.0.1,30106,beast_in")
    );
    let serial = args("aircraft_port=COM7\nreceiver=serial");
    assert!(serial.starts_with("--net-only --net ") && serial.contains("30106,beast_in"));
    assert!(
        args("receiver=serial").starts_with("--device-type rtlsdr "),
        "serial without a port: the dongle"
    );
    assert!(args("ais_dongle=AIS1\nreceiver=none").starts_with("--net-only --net "));
    assert!(args("ais_dongle=AIS1\ndongle=A1").contains("--device A1 "));
    Pc::new("ais_dongle=AIS1").bad("feeder"); // "the first dongle" could be the one for ships
}

#[test]
fn mlat_with_a_server_of_the_owners_own() {
    let at = "lat=-33.857\nlon=151.215\nalt=602.5";
    let want = |server: &str| {
        format!(
            "mlat --input 127.0.0.1:30005 --server {server} --lat -33.857 --lon 151.215 --alt 602.5 --user feeder-11111111 --uuid {OWN}"
        )
    };
    let pc = Pc::own(at);
    assert_eq!(pc.args("mlat"), want("192.0.2.10:40147"));
    match pc.plan("mlat") {
        Plan::Run { cmd, .. } => {
            assert!(cmd.program.ends_with("app/oceania-feeder.exe"));
        }
        p => panic!("{p:?}"),
    }
    assert_eq!(
        Pc::own(&format!("{at}\nmlathost=mlat.example.org\nmlatport=40148")).args("mlat"),
        want("mlat.example.org:40148")
    );
    assert_eq!(
        Pc::new(&format!("mlathost=mlat.example.org\nuuid={OWN}\n{at}")).args("mlat"),
        want("mlat.example.org:40147")
    );
    assert_eq!(
        Pc::own("lat=1\nlon=2\nalt=3").position(at).args("mlat"),
        want("192.0.2.10:40147")
    );
    assert!(Pc::own("lat=1\nlon=2").off("mlat").contains("altitude"));
    assert!(Pc::own("").off("mlat").contains("position"));
    for f in ["lat", "lon", "alt"] {
        for bad in ["abc", "12a", "1e5", "host.example", "1&calc"] {
            let pc = Pc::own(&format!("{at}\n{f}={bad}"));
            assert!(
                pc.bad("mlat").contains(&format!("{f} is not a number")),
                "{f}={bad}"
            );
        }
    }
}

#[test]
fn mlat_when_linked_goes_through_oceania_feeder_with_no_position() {
    let want = format!(
        "mlat --input 127.0.0.1:30005 --server 127.0.0.1:30147 --lat 90 --lon 0 --alt 0 --user {LINK} --uuid {LINK}"
    );
    assert_eq!(Pc::own("").linked().args("mlat"), want);
    assert_eq!(
        Pc::own("mlathost=mlat.example.org\nlat=1\nlon=2\nalt=3")
            .linked()
            .args("mlat"),
        want
    );
}

#[test]
fn mlat_off() {
    for pc in [Pc::own("mlat=0"), Pc::own("mlat=0").linked()] {
        assert!(pc.off("mlat").contains("turned off"));
        assert!(!pc.args("feeder").contains("mlat"));
    }
    assert!(
        Pc::own("receiver=serial")
            .linked()
            .off("mlat")
            .contains("no exact times")
    );
    assert!(
        Pc::own("receiver=none")
            .linked()
            .off("mlat")
            .contains("no receiver for aircraft")
    );
}

#[test]
fn serial_receiver_and_ship_dongle() {
    assert_eq!(
        Pc::new("aircraft_port=com12").args("aircraft"),
        "aircraft --serial COM12 --listen 30106"
    );
    Pc::new("").off("aircraft");
    assert_eq!(
        Pc::new("ais_dongle=00000162").args("aisradio"),
        "-d 00000162 -X OFF -q -u 127.0.0.1 30162"
    );
    Pc::new("").off("aisradio");
    assert!(
        Pc::new("dongle=A1\nais_dongle=A1")
            .bad("aisradio")
            .contains("same")
    );
    for part in ["aircraft", "aisradio"] {
        Pc::bare().off(part);
    }
}

#[test]
fn the_parts_with_the_token() {
    let c = "--config DATA/helper/helper.toml";
    let run = |ini: &str, part: &str| Pc::new(ini).args(part);
    assert_eq!(
        run("", "helper"),
        format!("{c} --state-dir DATA/helper/state run --link-ini DATA/state/link.ini")
    );
    assert_eq!(
        run("ais_port=COM3", "ais"),
        format!("{c} ais --serial COM3 --baud 38400")
    );
    assert_eq!(
        run("ais_port = COM12\nais_baud = 9600", "ais"),
        format!("{c} ais --serial COM12 --baud 9600")
    );
    assert_eq!(run("ais_dongle=162", "ais"), format!("{c} ais --udp 30162"));
    assert_eq!(
        run("ais_port=COM3\nais_dongle=162", "ais"),
        format!("{c} ais --serial COM3 --baud 38400 --udp 30162")
    );
    Pc::new("").off("ais");
    for on in ["", "rid=on&calc"] {
        assert_eq!(run(on, "rid"), format!("{c} rid"));
    }
    assert_eq!(Pc::bare().args("rid"), format!("{c} rid"));
    for off in ["rid=off", "rid = OFF", "rid=0"] {
        Pc::new(off).off("rid");
    }
    assert_eq!(
        run("antsdr = 172.31.100.2", "drones"),
        format!("{c} drones --antsdr 172.31.100.2")
    );
    assert_eq!(
        run("antsdr=172.31.100.2\nantsdr_port=52010", "drones"),
        format!("{c} drones --antsdr 172.31.100.2 --port 52010")
    );
    Pc::new("antsdr=172.31.100.2\nantsdr_port=80").bad("drones");
    Pc::new("").off("drones");
    for not in ["antsdr=any", "antsdr=0.0.0.0", "antsdr=10.0.0.7&calc"] {
        Pc::new(not).bad("drones");
    }
    // The installer makes and closes the token's folder. Without it nothing here may run: oceania-feeder
    // would make one every user can read.
    let open = Pc::new("ais_port=COM3");
    fs::remove_dir(open.paths().data.join("helper")).unwrap();
    for part in ["helper", "ais", "rid", "drones"] {
        assert!(
            open.bad(part).contains("Install the feeder again"),
            "{part}"
        );
    }
}

#[test]
fn a_command_is_shown_quoted_where_it_needs_it() {
    use oceania_feeder::feeder::Cmd;
    let cmd = Cmd {
        program: "C:\\Program Files\\Oceania Feeder\\readsb.exe".into(),
        args: vec!["--net".into(), "--write-json".into(), "C:\\x\\run".into()],
    };
    assert_eq!(
        cmd.to_string(),
        "\"C:\\Program Files\\Oceania Feeder\\readsb.exe\" --net --write-json \"C:\\x\\run\""
    );
}
