//! OceaniaFeederTray.exe: the feeder's icon near the clock, and the local pages it opens ([`oceania_feeder::tray`]).
//!
//! - no arguments: starts the icon and opens the map, or the Account page while this PC isn't linked.
//!   If the icon is there already, only the page opens.
//! - `--tray`: the icon only (at sign-in).
//! - `--save <settings>`: writes `feeder.ini`; started by itself as administrator.

#![windows_subsystem = "windows"]
// Windows' API for icons, menus and windows has no safe binding; each call says what it relies on.
#![allow(unsafe_code)]

use std::{
    process::ExitCode,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicIsize, AtomicU32, Ordering},
    },
    time::Duration,
};

use oceania_feeder::{
    config, link_api, status as clock,
    tray::{
        self, System, Tray,
        receivers::{Job, job},
        settings,
        status::{Facts, Level, Status, WEBSITE},
        win::{self, FEEDER, HELPER, Windows, note, open},
    },
};
use windows::{
    Win32::{
        Foundation::{
            ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT,
            WPARAM,
        },
        System::{
            LibraryLoader::GetModuleHandleW,
            Threading::{CreateEventW, CreateMutexW, INFINITE, WaitForSingleObject},
        },
        UI::{
            Shell::{
                NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIIF_WARNING, NIM_ADD,
                NIM_DELETE, NIM_MODIFY, NOTIFY_ICON_MESSAGE, NOTIFYICONDATAW, Shell_NotifyIconW,
            },
            WindowsAndMessaging::{
                AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
                DestroyWindow, DispatchMessageW, FindWindowW, GetCursorPos, GetMessageW,
                GetSystemMetrics, HICON, IMAGE_ICON, LR_SHARED, LoadImageW, MF_GRAYED, MF_POPUP,
                MF_SEPARATOR, MF_STRING, MSG, PostMessageW, PostQuitMessage, RegisterClassW,
                RegisterWindowMessageW, SM_CXSMICON, SM_CYSMICON, SetForegroundWindow,
                SetMenuDefaultItem, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu,
                TranslateMessage, WINDOW_EX_STYLE, WM_APP, WM_CLOSE, WM_DESTROY, WM_LBUTTONDBLCLK,
                WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WNDCLASSW, WS_OVERLAPPED,
            },
        },
    },
    core::{HSTRING, PCWSTR, w},
};

/// From the icon: something was done with the mouse.
const MOUSE: u32 = WM_APP + 1;
/// From the threads: there is a new [`Status`], or something to say.
const NEWS: u32 = WM_APP + 2;
/// From another start of this program: open a page.
const OPEN: u32 = WM_APP + 3;
const LOOK_EVERY: Duration = Duration::from_secs(3);

struct App {
    tray: Arc<Tray>,
    status: Mutex<Option<Status>>,
    /// To be shown as a message by the icon: the words, and whether they are a warning.
    say: Mutex<Vec<(String, bool)>>,
    window: AtomicIsize,
    /// Windows' message for "the taskbar was made anew": the icon has to be added again.
    taskbar: AtomicU32,
}

static APP: OnceLock<App> = OnceLock::new();

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["--save", hex] => {
            return match win::save_as_administrator(hex) {
                Ok(true) => ExitCode::SUCCESS,
                Ok(false) => ExitCode::from(win::NO_FIREWALL as u8),
                Err(e) => {
                    note(&format!("the settings were not saved: {e}"));
                    ExitCode::FAILURE
                }
            };
        }
        [] => run(true),
        _ => run(false),
    }
    ExitCode::SUCCESS
}

fn run(open_page: bool) {
    let port = std::env::var("FEEDER_MAP_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(link_api::TRAY_PORT);
    let web = std::env::current_exe()
        .ok()
        .and_then(|e| Some(e.parent()?.join("tray")))
        .unwrap_or_default();
    let link_port = config::DEFAULT_LINK_PORT.unwrap_or(0);
    let app = APP.get_or_init(|| App {
        tray: Arc::new(Tray::new(
            web,
            win::data_dir(),
            port,
            link_port,
            Arc::new(Windows),
        )),
        status: Mutex::default(),
        say: Mutex::default(),
        window: AtomicIsize::new(0),
        taskbar: AtomicU32::new(0),
    });
    // With another port (for trying it out) it runs beside an installed one.
    let mut name = "Local\\OceaniaFeederTray".to_owned();
    if port != link_api::TRAY_PORT {
        name += &port.to_string();
    }
    let quit_name = HSTRING::from(format!("{name}-Quit"));
    // SAFETY: plain calls; both handles are kept until the process ends. The installer looks for the
    // mutex and sets the event to have the icon closed.
    let quit = unsafe {
        let mutex = CreateMutexW(None, true, &HSTRING::from(&name));
        if mutex.is_err() || GetLastError() == ERROR_ALREADY_EXISTS {
            // The icon knows on which port its pages are.
            if open_page
                && FindWindowW(w!("OceaniaFeederTray"), &HSTRING::from(&name))
                    .and_then(|w| PostMessageW(Some(w), OPEN, WPARAM(0), LPARAM(0)))
                    .is_err()
            {
                app.open_start();
            }
            return;
        }
        CreateEventW(None, false, false, &quit_name)
    };
    let Some(window) = make_window(app, &name) else {
        note("the icon's window could not be made");
        return;
    };
    app.window.store(window.0 as isize, Ordering::Relaxed);
    icon(window, NIM_ADD, None);
    if let Ok(quit) = quit {
        let quit = quit.0 as isize;
        std::thread::spawn(move || {
            // SAFETY: the event stays open as long as the process.
            unsafe { WaitForSingleObject(HANDLE(quit as _), INFINITE) };
            note("asked to close by the installer");
            app.post(WM_CLOSE);
        });
    }
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        match rt {
            Ok(rt) => rt.block_on(async {
                tokio::spawn(tray::serve(app.tray.clone()));
                watch(app, open_page).await;
            }),
            Err(e) => note(&format!("the pages can't be served: {e}")),
        }
    });
    let mut m = MSG::default();
    // SAFETY: the usual message loop, on the thread that made the window.
    unsafe {
        while GetMessageW(&mut m, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
    win::finish();
}

/// Looks at everything every few seconds and tells the icon.
async fn watch(app: &'static App, open_page: bool) {
    for _ in 0..50 {
        if app.tray.listening.load(Ordering::Relaxed) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if open_page {
        app.open_start();
    }
    let _ = tokio::task::spawn_blocking(move || new_receivers(app)).await;
    let mut before = None;
    loop {
        let link = app.tray.link().await;
        if let Ok(mut f) = tokio::task::spawn_blocking(move || look(app)).await {
            f.link = link;
            let host = f.ini.get("host").cloned().unwrap_or_default();
            if !host.is_empty() && !f.ini_linked && !f.own_connected {
                let port = own_port(&f);
                let reach = tokio::net::TcpStream::connect((host, port));
                let done = tokio::time::timeout(Duration::from_secs(4), reach).await;
                f.own_reachable = Some(matches!(done, Ok(Ok(_))));
            }
            let s = Status::of(&f, &mut before);
            *app.tray.dongle.lock().unwrap_or_else(|e| e.into_inner()) = s.dongle;
            let old = app
                .status
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .replace(s.clone());
            if old.is_some_and(|o| o.level != s.level) {
                app.say(s.words, s.level != Level::Green);
            }
            app.post(NEWS);
        }
        tokio::time::sleep(LOOK_EVERY).await;
    }
}

fn own_port(f: &Facts) -> u16 {
    f.ini.get("port").and_then(|p| p.parse().ok()).unwrap_or(0)
}

fn look(app: &App) -> Facts {
    let data = &app.tray.data;
    let log = |part: &str| win::tail(&data.join("logs").join(format!("{part}_rCURRENT.log")));
    let mut f = Facts {
        service: win::service_state(FEEDER),
        ini: settings::read_all(data),
        ini_linked: app.tray.ini_linked(),
        feeder_log: log("feeder"),
        aircraft_log: log("aircraft"),
        mlat_log: log("mlat"),
        aircraft: std::fs::read(data.join("run").join("aircraft.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok()),
        now: clock::unix_now() as f64,
        ..Facts::default()
    };
    if !f.ini_linked && f.ini.get("host").is_some_and(|h| !h.is_empty()) {
        f.own_connected = win::readsb_connected(own_port(&f));
    }
    f
}

/// Says once that a receiver is plugged in that isn't set up yet, known by its USB ID or serial number
/// alone (no port is opened).
fn new_receivers(app: &App) {
    let s = settings::Settings::from_ini(&settings::read_all(&app.tray.data));
    let mut new = Vec::new();
    if s.ais_port.is_empty() && Windows.ports().iter().any(|p| p.daisy) {
        new.push("a dAISy (ships)");
    }
    let ships = |d: &String| job(d) == Some(Job::Ships);
    if s.ais_dongle.is_empty() && Windows.dongles().unwrap_or_default().iter().any(ships) {
        new.push("an RTL-SDR labelled for ships");
    }
    if !new.is_empty() {
        let new = new.join(" and ");
        app.say(
            format!("Plugged in, not used yet: {new}. Open Settings, then Find receivers."),
            false,
        );
    }
}

impl App {
    fn page(&self, path: &str) {
        open(&format!("http://127.0.0.1:{}/{path}", self.tray.port()));
    }

    /// Where someone who starts the program wants to be.
    fn open_start(&self) {
        self.page(if self.tray.ini_linked() {
            ""
        } else {
            "setup/#account"
        });
    }

    fn post(&self, message: u32) {
        let window = HWND(self.window.load(Ordering::Relaxed) as _);
        // SAFETY: a message without pointers; a window that is gone only makes it fail.
        let _ = unsafe { PostMessageW(Some(window), message, WPARAM(0), LPARAM(0)) };
    }

    fn say(&self, words: String, warning: bool) {
        self.say
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((words, warning));
        self.post(NEWS);
    }

    fn status(&self) -> Option<Status> {
        self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

fn instance() -> HINSTANCE {
    // SAFETY: asks for this program's own handle.
    unsafe { GetModuleHandleW(None) }
        .map(Into::into)
        .unwrap_or_default()
}

fn make_window(app: &App, name: &str) -> Option<HWND> {
    let class = WNDCLASSW {
        lpfnWndProc: Some(on_message),
        hInstance: instance(),
        lpszClassName: w!("OceaniaFeederTray"),
        ..Default::default()
    };
    // SAFETY: the class's strings are static and its procedure lives as long as the program. The window
    // is never shown; a real one (not "message-only") hears of a new taskbar.
    unsafe {
        app.taskbar.store(
            RegisterWindowMessageW(w!("TaskbarCreated")),
            Ordering::Relaxed,
        );
        RegisterClassW(&class);
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("OceaniaFeederTray"),
            &HSTRING::from(name),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance()),
            None,
        )
        .ok()
    }
}

/// Copies `text` into one of the icon's fixed fields, cut to fit with a 0 after it.
fn put(field: &mut [u16], text: &str) {
    let mut at = 0;
    for c in text.chars() {
        let mut two = [0; 2];
        let units = c.encode_utf16(&mut two);
        if at + units.len() >= field.len() {
            break;
        }
        field[at..at + units.len()].copy_from_slice(units);
        at += units.len();
    }
    field[at] = 0;
}

/// Adds, changes or removes the icon, with something to say or without.
fn icon(window: HWND, what: NOTIFY_ICON_MESSAGE, say: Option<(String, bool)>) {
    let status = APP.get().and_then(App::status);
    // The icons' numbers in the program's resources (build.rs).
    let (number, tip) = match &status {
        Some(s) => {
            let n = match s.level {
                Level::Green => 2,
                Level::Amber => 3,
                Level::Red => 4,
            };
            (n, s.tip.as_str())
        }
        None => (1, "Oceania Feeder"),
    };
    let mut d = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: MOUSE,
        ..Default::default()
    };
    put(&mut d.szTip, tip);
    if let Some((words, warning)) = say {
        d.uFlags |= NIF_INFO;
        d.dwInfoFlags = if warning { NIIF_WARNING } else { NIIF_INFO };
        put(&mut d.szInfoTitle, "Oceania Feeder");
        put(&mut d.szInfo, &words);
    }
    // SAFETY: a resource is named by its number in place of a string; shared icons are never freed. The
    // structure is ours, with its size set.
    unsafe {
        let icon = LoadImageW(
            Some(instance()),
            PCWSTR(number as *const u16),
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            LR_SHARED,
        );
        d.hIcon = HICON(icon.map(|h| h.0).unwrap_or_default());
        // Not there yet: Windows may have been too busy at sign-in to take it.
        if !Shell_NotifyIconW(what, &d).as_bool() && what == NIM_MODIFY {
            let _ = Shell_NotifyIconW(NIM_ADD, &d);
        }
    }
}

unsafe extern "system" fn on_message(window: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let Some(app) = APP.get() else {
        // SAFETY: hands on what Windows gave.
        return unsafe { DefWindowProcW(window, m, w, l) };
    };
    match m {
        MOUSE => match l.0 as u32 {
            WM_LBUTTONUP | WM_RBUTTONUP => menu(app, window),
            WM_LBUTTONDBLCLK => app.page(""),
            _ => {}
        },
        NEWS => {
            icon(window, NIM_MODIFY, None);
            let say = std::mem::take(&mut *app.say.lock().unwrap_or_else(|e| e.into_inner()));
            for s in say {
                icon(window, NIM_MODIFY, Some(s));
            }
        }
        OPEN => app.open_start(),
        WM_CLOSE => {
            icon(window, NIM_DELETE, None);
            // SAFETY: our own window, on its own thread.
            let _ = unsafe { DestroyWindow(window) };
        }
        // SAFETY: ends the message loop of this thread.
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ if m == app.taskbar.load(Ordering::Relaxed) => icon(window, NIM_ADD, None),
        // SAFETY: hands on what Windows gave.
        _ => return unsafe { DefWindowProcW(window, m, w, l) },
    }
    LRESULT(0)
}

#[derive(Clone, Copy)]
enum Do {
    Page(&'static str),
    Website,
    Logs,
    Service(&'static str),
    Exit,
}

fn menu(app: &'static App, window: HWND) {
    let status = app.status();
    let linked = status
        .as_ref()
        .map_or_else(|| app.tray.ini_linked(), |s| s.linked);
    let mut items = vec![
        ("Open map", Do::Page("")),
        (
            "Network map (aircraft, ships, drones)",
            Do::Page("network/"),
        ),
        ("Account (oceania.watch)...", Do::Page("setup/#account")),
        ("Antenna position...", Do::Page("setup/#position")),
        ("Settings...", Do::Page("setup/#settings")),
        ("Open log folder", Do::Logs),
    ];
    if linked {
        items[3] = ("Set this feeder's location on the website", Do::Website);
    }
    let services = [
        ("Start", Do::Service("start")),
        ("Stop", Do::Service("stop")),
        ("Restart", Do::Service("restart")),
    ];
    let mut all = Vec::new();
    // SAFETY: the menus are made, shown and freed here, on the window's thread; the texts are copied by
    // the calls. The window is brought to the front, or the menu would stay when clicked beside.
    let chosen = unsafe {
        let (Ok(menu), Ok(sub)) = (CreatePopupMenu(), CreatePopupMenu()) else {
            return;
        };
        let mut add = |to, text: &str, what| {
            all.push(what);
            let _ = AppendMenuW(to, MF_STRING, all.len(), &HSTRING::from(text));
        };
        let line = |text: &str| {
            // a name may have an & in it, which a menu takes for an underline
            let text = HSTRING::from(text.replace('&', "&&"));
            let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, &text);
        };
        let bar = || {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        };
        match &status {
            Some(s) => s.lines.iter().for_each(|l| line(l)),
            None => line("Looking..."),
        }
        bar();
        for (text, what) in items {
            add(menu, text, what);
        }
        let _ = SetMenuDefaultItem(menu, 1, 0);
        for (text, what) in services {
            add(sub, text, what);
        }
        let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, w!("Service"));
        bar();
        add(menu, "Exit (the feeder keeps running)", Do::Exit);
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        let _ = SetForegroundWindow(window);
        let chosen = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            at.x,
            at.y,
            None,
            window,
            None,
        );
        let _ = PostMessageW(Some(window), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu); // and `sub` with it
        chosen.0 as usize
    };
    match chosen.checked_sub(1).and_then(|i| all.get(i)) {
        Some(Do::Page(p)) => app.page(p),
        Some(Do::Website) => open(WEBSITE),
        Some(Do::Logs) => open(&app.tray.data.join("logs").display().to_string()),
        Some(Do::Service(what)) => {
            let what = *what;
            std::thread::spawn(move || {
                if !service(what) {
                    app.say(format!("Could not {what} the feeder's services."), true);
                }
            });
        }
        Some(Do::Exit) => app.post(WM_CLOSE),
        None => {}
    }
}

/// Both services, so that a stopped feeder lets go of its dongles and COM ports.
fn service(what: &str) -> bool {
    let mut ok = true;
    if what != "start" {
        ok &= win::control(FEEDER, false).is_ok() & win::control(HELPER, false).is_ok();
    }
    if what != "stop" {
        ok &= win::control(HELPER, true).is_ok() & win::control(FEEDER, true).is_ok();
    }
    ok
}
