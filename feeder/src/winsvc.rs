//! `oceania-feeder service feeder|helper`: the two Windows services.

// Two exceptions to the crate's rule: the service library's entry point, and the job object below.
#![allow(unsafe_code)]

use std::{
    ffi::OsString,
    sync::{OnceLock, mpsc},
    time::Duration,
};

use windows::Win32::System::{
    JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    },
    Threading::GetCurrentProcess,
};
use windows_service::{
    define_windows_service,
    service::{
        ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus,
        ServiceType,
    },
    service_control_handler::{self, ServiceControlHandlerResult},
    service_dispatcher,
};

use crate::{
    feeder::{self, Paths, Role},
    supervise::{RESTART, Supervisor},
};

const LOOK_EVERY: Duration = Duration::from_secs(1);

static ROLE: OnceLock<Role> = OnceLock::new();

define_windows_service!(ffi_main, service_main);

/// Runs as the service Windows started this program for. Fails when started by hand.
pub fn run(role: Role) -> Result<(), String> {
    let _ = ROLE.set(role);
    // Windows doesn't look at the name for a service with a process of its own.
    service_dispatcher::start("", ffi_main).map_err(|e| {
        format!("Windows runs this as a service; it can't be started by hand ({e}). --show prints what it would run.")
    })
}

fn service_main(_: Vec<OsString>) {
    let (tx, rx) = mpsc::channel();
    let handler = move |c| match c {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            let _ = tx.send(());
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    };
    let Ok(status) = service_control_handler::register("", handler) else {
        return;
    };
    let tell = |state, accept, exit| {
        let _ = status.set_service_status(ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: state,
            controls_accepted: accept,
            exit_code: ServiceExitCode::Win32(exit),
            checkpoint: 0,
            wait_hint: Duration::from_secs(10),
            process_id: None,
        });
    };
    let role = *ROLE.get().unwrap_or(&Role::Feeder);
    let Ok(paths) = Paths::installed() else {
        return tell(ServiceState::Stopped, ServiceControlAccept::empty(), 1);
    };
    end_children_with_us();
    let mut s = Supervisor::new(paths.app.clone(), paths.logs(), RESTART);
    tell(
        ServiceState::Running,
        ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
        0,
    );
    loop {
        s.tick(&feeder::plans(role, &paths));
        if rx.recv_timeout(LOOK_EVERY) != Err(mpsc::RecvTimeoutError::Timeout) {
            break;
        }
    }
    tell(ServiceState::StopPending, ServiceControlAccept::empty(), 0);
    s.stop();
    tell(ServiceState::Stopped, ServiceControlAccept::empty(), 0);
}

/// Puts this process in a job that ends all in it when this process goes, however it goes: a readsb
/// left behind would keep the dongle from the next one. Programs started later are in it too.
fn end_children_with_us() {
    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: plain calls with a structure of the size given. The job's handle is never closed here:
    // Windows closes it with the process, and that is what ends the others.
    let done = unsafe {
        CreateJobObjectW(None, None).and_then(|job| {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&info).cast(),
                size_of_val(&info) as u32,
            )?;
            AssignProcessToJobObject(job, GetCurrentProcess())
        })
    };
    if let Err(e) = done {
        crate::log::info(&format!(
            "no job object ({e}): a crash may leave programs behind"
        ));
    }
}
