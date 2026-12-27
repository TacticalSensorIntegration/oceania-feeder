//! What the tray asks of Windows: devices, COM ports, programs, connections and the services.

// C APIs of Windows with no safe binding; each call says what it relies on.
#![allow(unsafe_code)]

use std::{
    io::{Read, Seek, SeekFrom, Write},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Devices::DeviceAndDriverInstallation::{
            CM_GETIDLIST_FILTER_ENUMERATOR, CM_GETIDLIST_FILTER_PRESENT,
            CM_Get_Device_ID_List_SizeW, CM_Get_Device_ID_ListW, CR_SUCCESS,
        },
        Foundation::{CloseHandle, HANDLE, HWND},
        NetworkManagement::IpHelper::{
            GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID,
            TCP_TABLE_OWNER_PID_CONNECTIONS,
        },
        System::{
            Com::CoTaskMemFree,
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            SystemInformation::GetSystemDirectoryW,
            Threading::{CREATE_NO_WINDOW, GetExitCodeProcess, INFINITE, WaitForSingleObject},
        },
        UI::{
            Shell::{
                FOLDERID_ProgramData, KF_FLAG_DEFAULT, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS,
                SHELLEXECUTEINFOW, SHGetKnownFolderPath, ShellExecuteExW, ShellExecuteW,
            },
            WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL},
        },
    },
    core::{HSTRING, PCWSTR, w},
};
use windows_service::{
    service::{ServiceAccess, ServiceState},
    service_manager::{ServiceManager, ServiceManagerAccess},
};

use super::{
    System,
    receivers::{self, Heard, Port},
    settings::Settings,
};
use crate::aero::{self, Kind};

pub const FEEDER: &str = "OceaniaFeeder";
/// The link, ships and drones: what needs the token.
pub const HELPER: &str = "OceaniaFeederHelper";
const SERVICE_WAIT: Duration = Duration::from_secs(40);
/// Windows' error for starting a service the owner disabled.
const DISABLED: i32 = 1058;
/// Its error for a service that isn't there (the installer can leave one out).
const MISSING: i32 = 1060;
/// `--save` ends with this when only the firewall is missing.
pub const NO_FIREWALL: u32 = 2;
/// Also in feeder.iss.
const FIREWALL_RULE: &str = "Oceania Feeder ANTSDR";
/// Held while a dAISy is tested with the service paused.
static TESTING: Mutex<()> = Mutex::new(());

/// `%ProgramData%\Oceania Feeder`, from Windows itself: a user can change what the environment says,
/// and the settings are written there with an administrator's rights.
pub fn data_dir() -> PathBuf {
    // SAFETY: a plain call; the string it returns is copied and then freed as documented.
    let base = unsafe {
        SHGetKnownFolderPath(&FOLDERID_ProgramData, KF_FLAG_DEFAULT, None).map(|p| {
            let s = p.to_string();
            CoTaskMemFree(Some(p.0.cast()));
            s
        })
    };
    let base = match base {
        Ok(Ok(s)) => s,
        _ => "C:\\ProgramData".into(),
    };
    Path::new(&base).join("Oceania Feeder")
}

/// Opens a page or a folder as if the user had double-clicked it.
pub fn open(what: &str) {
    // SAFETY: a plain call with strings that outlive it.
    unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(what),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// Adds a line to `tray.log` in the user's own folder.
pub fn note(words: &str) {
    let Some(dir) =
        std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Oceania Feeder"))
    else {
        return;
    };
    let file = dir.join("tray.log");
    let _ = std::fs::create_dir_all(&dir);
    if std::fs::metadata(&file).is_ok_and(|m| m.len() > 512 * 1024) {
        let _ = std::fs::rename(&file, dir.join("tray.log.old"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
    {
        let _ = write!(
            f,
            "{} {}\r\n",
            crate::log::utc_now(),
            crate::log::redact(words)
        );
    }
}

/// The end of a log, at most 96 KB.
pub fn tail(path: &Path) -> String {
    let read = || -> std::io::Result<Vec<u8>> {
        let mut f = std::fs::File::open(path)?;
        let from = f.metadata()?.len().saturating_sub(96 * 1024);
        f.seek(SeekFrom::Start(from))?;
        let mut b = Vec::new();
        f.take(128 * 1024).read_to_end(&mut b)?;
        Ok(b)
    };
    String::from_utf8_lossy(&read().unwrap_or_default()).into_owned()
}

// ------------------------------------------------------------------------------ services

fn service(
    name: &str,
    access: ServiceAccess,
) -> windows_service::Result<windows_service::service::Service> {
    ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?
        .open_service(name, access | ServiceAccess::QUERY_STATUS)
}

/// `running`, `stopped`...; `None` when it isn't installed.
pub fn service_state(name: &str) -> Option<String> {
    let s = service(name, ServiceAccess::empty())
        .ok()?
        .query_status()
        .ok()?;
    Some(
        match s.current_state {
            ServiceState::Running => "running",
            ServiceState::Stopped => "stopped",
            ServiceState::StartPending => "starting",
            ServiceState::StopPending => "stopping",
            _ => "paused",
        }
        .to_owned(),
    )
}

/// Starts or stops a service and waits until it has. The installer lets signed-in users do that. One
/// the owner disabled, or that isn't there, is left alone.
pub fn control(name: &str, start: bool) -> Result<(), String> {
    let go = || -> windows_service::Result<bool> {
        let s = service(name, ServiceAccess::START | ServiceAccess::STOP)?;
        let (want, other) = if start {
            (ServiceState::Running, ServiceState::StartPending)
        } else {
            (ServiceState::Stopped, ServiceState::StopPending)
        };
        let now = s.query_status()?.current_state;
        if now != want && now != other {
            if start {
                s.start::<&str>(&[])?;
            } else {
                s.stop()?;
            }
        }
        let end = Instant::now() + SERVICE_WAIT;
        while Instant::now() < end {
            if s.query_status()?.current_state == want {
                return Ok(true);
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Ok(false)
    };
    let why = match go() {
        Ok(true) => return Ok(()),
        Ok(false) => "it took too long".to_owned(),
        Err(windows_service::Error::Winapi(e))
            if matches!(e.raw_os_error(), Some(DISABLED | MISSING)) =>
        {
            return Ok(());
        }
        Err(windows_service::Error::Winapi(e)) => e.to_string(),
        Err(e) => e.to_string(),
    };
    let what = if start { "start" } else { "stop" };
    note(&format!("couldn't {what} {name}: {why}"));
    Err(why)
}

// ------------------------------------------------------------------------------ programs

struct Program {
    id: u32,
    parent: u32,
    name: String,
}

fn programs() -> Vec<Program> {
    let mut all = Vec::new();
    let mut e = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: the structure is ours, with its size set as the calls want it; the handle is closed once.
    unsafe {
        let Ok(list) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return all;
        };
        let mut more = Process32FirstW(list, &mut e).is_ok();
        while more {
            let end = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(0);
            all.push(Program {
                id: e.th32ProcessID,
                parent: e.th32ParentProcessID,
                name: String::from_utf16_lossy(&e.szExeFile[..end]).to_lowercase(),
            });
            more = Process32NextW(list, &mut e).is_ok();
        }
        let _ = CloseHandle(list);
    }
    all
}

/// readsb has a connection to this port somewhere else.
pub fn readsb_connected(port: u16) -> bool {
    let ids: Vec<u32> = programs()
        .into_iter()
        .filter(|p| p.name == "readsb.exe")
        .map(|p| p.id)
        .collect();
    const IPV4: u32 = 2;
    const IPV6: u32 = 23;
    const ESTABLISHED: u32 = 5;
    // Windows gives the port in network order in the low half.
    let is = |state: u32, remote: u32, owner: u32| {
        state == ESTABLISHED && u16::from_be(remote as u16) == port && ids.contains(&owner)
    };
    !ids.is_empty()
        && (tcp_rows::<MIB_TCPROW_OWNER_PID>(IPV4)
            .iter()
            .any(|r| is(r.dwState, r.dwRemotePort, r.dwOwningPid))
            || tcp_rows::<MIB_TCP6ROW_OWNER_PID>(IPV6)
                .iter()
                .any(|r| is(r.dwState, r.dwRemotePort, r.dwOwningPid)))
}

/// `Row` must be the row type Windows uses for this address family (both are only `u32`s and bytes).
fn tcp_rows<Row: Copy>(family: u32) -> Vec<Row> {
    let mut size = 32 * 1024u32;
    for _ in 0..4 {
        let mut buf = vec![0u32; size as usize / 4 + 1];
        size = (buf.len() * 4) as u32;
        // SAFETY: the buffer is `size` bytes long and aligned for these tables. On success it holds a
        // count and then that many rows; no more are read than fit in it.
        unsafe {
            let done = GetExtendedTcpTable(
                Some(buf.as_mut_ptr().cast()),
                &mut size,
                false,
                family,
                TCP_TABLE_OWNER_PID_CONNECTIONS,
                0,
            );
            if done == 0 {
                let fit = (buf.len() - 1) * 4 / size_of::<Row>();
                let rows = buf.as_ptr().add(1).cast::<Row>();
                return (0..(buf[0] as usize).min(fit))
                    .map(|i| rows.add(i).read_unaligned())
                    .collect();
            }
        }
        size += 4096;
    }
    Vec::new()
}

// ------------------------------------------------------------------------------ devices

/// The IDs of the USB devices plugged in now.
fn usb_devices() -> Option<Vec<String>> {
    let flags = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
    let mut len = 0;
    // SAFETY: plain calls; the second is given the buffer's true length.
    let buf = unsafe {
        if CM_Get_Device_ID_List_SizeW(&mut len, w!("USB"), flags) != CR_SUCCESS {
            return None;
        }
        // room for one plugged in between the two calls
        let mut buf = vec![0u16; len as usize + 1024];
        if CM_Get_Device_ID_ListW(w!("USB"), &mut buf, flags) != CR_SUCCESS {
            return None;
        }
        buf
    };
    Some(
        buf.split(|c| *c == 0)
            .filter(|s| !s.is_empty())
            .map(String::from_utf16_lossy)
            .collect(),
    )
}

pub struct Windows;

impl System for Windows {
    fn dongles(&self) -> Option<Vec<String>> {
        let all = usb_devices()?;
        Some(
            all.iter()
                .filter_map(|id| receivers::dongle_serial(id))
                .collect(),
        )
    }

    fn ports(&self) -> Vec<Port> {
        // The usual USB serial chips; not GPS receivers and ESP32 boards.
        const CHIPS: [u16; 6] = [0x0403, 0x10C4, 0x1A86, 0x067B, 0x0483, 0x04D8];
        let mut all: Vec<Port> = serialport::available_ports()
            .unwrap_or_default()
            .into_iter()
            .filter(|p| super::settings::is_com(&p.port_name))
            .map(|p| {
                let usb = match &p.port_type {
                    serialport::SerialPortType::UsbPort(u) => (u.vid, u.pid),
                    _ => (0, 0),
                };
                Port {
                    name: p.port_name,
                    daisy: usb == (0x16D0, 0x0B03),
                    candidate: CHIPS.contains(&usb.0),
                }
            })
            .collect();
        all.sort_by_key(|p| p.name[3..].parse::<u32>().unwrap_or(0));
        all.dedup_by(|a, b| a.name == b.name);
        all
    }

    fn other_catcher(&self) -> bool {
        let all = programs();
        // The feeder's own was started by its service.
        let ours = |id| {
            all.iter()
                .any(|p| p.id == id && p.name == "oceania-feeder.exe")
        };
        all.iter()
            .any(|p| p.name == "ais-catcher.exe" && !ours(p.parent))
    }

    fn listen(&self, port: &str) -> Option<Heard> {
        let heard = aero::identify(port, &aero::all_speeds());
        note(&format!("listened to {port}: {heard:?}"));
        let (kind, baud) = heard.ok()??;
        Some(Heard {
            port: port.to_owned(),
            kind: match kind {
                Kind::Aerobits => "aerobits",
                Kind::Beast | Kind::Hex => "aircraft",
                Kind::Ais => "ais",
            }
            .to_owned(),
            baud: baud.to_string(),
        })
    }

    fn save(&self, s: &Settings) -> Result<(), String> {
        let json = serde_json::to_vec(s).map_err(|e| e.to_string())?;
        let hex: String = json.iter().map(|b| format!("{b:02x}")).collect();
        let mut firewall = true;
        match as_administrator(&format!("--save {hex}")) {
            Ok(0) => {}
            Ok(NO_FIREWALL) => firewall = false,
            Ok(code) => {
                note(&format!("saving the settings ended with {code}"));
                return Err(
                    "The settings could not be written. Install the feeder again if this stays so."
                        .into(),
                );
            }
            Err(e) => {
                note(&format!("no permission to save the settings: {e}"));
                return Err("Not saved: Windows' permission was not given.".into());
            }
        }
        // The services see the change themselves. One that was stopped is started.
        let failed = [HELPER, FEEDER]
            .iter()
            .filter(|n| control(n, true).is_err())
            .count();
        if failed > 0 {
            return Err(
                "The settings are saved, but part of the feeder didn't start. Restart this PC."
                    .into(),
            );
        }
        if !firewall {
            return Err(format!(
                "The settings are saved, but Windows Firewall wasn't opened for the ANTSDR, so it can't connect. \
                 Allow oceania-feeder.exe on port {} in Windows Firewall.",
                s.antsdr_port
            ));
        }
        Ok(())
    }

    fn test_daisy(&self, port: &str, baud: u32) -> Result<String, String> {
        let _testing = TESTING.lock();
        // The service holds the port, and carries everything else too: whatever happens, it goes on after.
        let was_running = service_state(HELPER).as_deref() == Some("running");
        let paused = if was_running {
            control(HELPER, false)
        } else {
            Ok(())
        };
        let done = match paused {
            Ok(()) => crate::ais::test_daisy(port, baud),
            Err(e) => Err(format!(
                "Couldn't pause the feeder's service to free {port}: {e}"
            )),
        };
        note(&format!("dAISy test on {port}: {done:?}"));
        if was_running && control(HELPER, true).is_err() && control(HELPER, true).is_err() {
            return Err("After the test the feeder's service didn't start again, so nothing is sent. Restart this PC.".into());
        }
        done
    }
}

/// Waits for a dAISy test to end, which starts the service again.
pub fn finish() {
    drop(TESTING.lock());
}

/// Runs this program once more with these arguments, as administrator: Windows asks the user. It lies
/// in Program Files, so nobody else can put another in its place. Returns its exit code.
fn as_administrator(args: &str) -> Result<u32, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let (exe, args) = (HSTRING::from(exe.as_os_str()), HSTRING::from(args));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        hwnd: HWND::default(),
        lpVerb: w!("runas"),
        lpFile: PCWSTR(exe.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    let mut code = 1;
    // SAFETY: the structure is filled in as documented and its strings outlive the call; the process
    // handle it gives is used while open and closed once.
    unsafe {
        ShellExecuteExW(&mut info).map_err(|e| e.to_string())?;
        if info.hProcess == HANDLE::default() {
            return Err("nothing was started".into());
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let got = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        got.map_err(|e| e.to_string())?;
    }
    Ok(code)
}

/// `--save`, as administrator: the settings are checked again, as anyone may start this.
/// `Ok(false)`: saved, but the firewall wasn't opened for the ANTSDR.
pub fn save_as_administrator(hex: &str) -> Result<bool, String> {
    let bytes: Option<Vec<u8>> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok())
        .collect();
    let s: Settings =
        serde_json::from_slice(&bytes.ok_or("not hexadecimal")?).map_err(|e| e.to_string())?;
    s.check(false)?;
    let ini = data_dir().join("feeder.ini");
    let before = Settings::from_ini(&crate::feeder::read_ini(&ini).unwrap_or_default()).antsdr;
    s.save(&ini).map_err(|e| e.to_string())?;
    Ok((before.is_empty() && s.antsdr.is_empty()) || open_firewall(&s.antsdr, &s.antsdr_port))
}

/// Lets the ANTSDR at `from`, and nothing else, reach oceania-feeder on `port`; empty: nothing at all. The
/// uninstaller takes the rules out by their name too.
fn open_firewall(from: &str, port: &str) -> bool {
    let run = |args: &[&str]| {
        let done = std::process::Command::new(system_dir().join("netsh.exe"))
            .args(["advfirewall", "firewall"])
            .args(args)
            .creation_flags(CREATE_NO_WINDOW.0)
            .output();
        let ok = done.as_ref().is_ok_and(|o| o.status.success());
        if !ok {
            note(&format!("netsh {args:?}: {done:?}"));
        }
        ok
    };
    let name = format!("name={FIREWALL_RULE}");
    let _ = run(&["delete", "rule", &name]); // there may be none
    if from.is_empty() {
        return true;
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let program = format!(
        "program={}",
        exe.with_file_name("oceania-feeder.exe").display()
    );
    let port = format!("localport={port}");
    let remote = format!("remoteip={from}");
    ["protocol=TCP", "protocol=UDP"].iter().all(|protocol| {
        run(&[
            "add",
            "rule",
            &name,
            "dir=in",
            "action=allow",
            &program,
            protocol,
            &port,
            &remote,
        ])
    })
}

/// Windows' own programs, from Windows itself and not from the environment.
fn system_dir() -> PathBuf {
    let mut b = [0u16; 260];
    // SAFETY: the buffer is ours and its length goes with it.
    let n = unsafe { GetSystemDirectoryW(Some(&mut b)) } as usize;
    match b.get(..n) {
        Some(s) if n > 0 => String::from_utf16_lossy(s).into(),
        _ => "C:\\Windows\\System32".into(),
    }
}
