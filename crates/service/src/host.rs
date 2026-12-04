use mdc_core::board;
use mdc_service::{BOARD, LIGHTS, NAME, pipe::Pipe};
use std::{
    ffi::OsString,
    io,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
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

static RUNNING: AtomicBool = AtomicBool::new(true);
define_windows_service!(service_main, entry);

pub fn dispatch() -> windows_service::Result<()> {
    service_dispatcher::start(NAME, service_main)
}

fn entry(_: Vec<OsString>) {
    let Ok(handle) = service_control_handler::register(NAME, |event| {
        match event {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                RUNNING.store(false, Ordering::Release)
            }
            ServiceControl::Interrogate => {}
            _ => return ServiceControlHandlerResult::NotImplemented,
        }
        ServiceControlHandlerResult::NoError
    }) else {
        return;
    };
    let mut status = ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: ServiceState::Running,
        controls_accepted: ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
        exit_code: ServiceExitCode::Win32(0),
        checkpoint: 0,
        wait_hint: Duration::ZERO,
        process_id: None,
    };
    let result = serve(|| {
        handle
            .set_service_status(status.clone())
            .map_err(io::Error::other)
    });
    status.current_state = ServiceState::Stopped;
    status.controls_accepted = ServiceControlAccept::empty();
    if result.is_err() {
        status.exit_code = ServiceExitCode::ServiceSpecific(1);
    }
    let _ = handle.set_service_status(status);
}

fn serve(ready: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    let mut board = Pipe::create(BOARD)?;
    let mut lights = Pipe::create(LIGHTS)?;
    ready()?;
    thread::scope(|scope| {
        let monitor = scope.spawn(|| {
            let result = board.listen(&RUNNING, monitor_session);
            RUNNING.store(false, Ordering::Release);
            result
        });
        // The lighting job belongs to the service, independent of either pipe connection.
        let mut output = crate::output::Player::default();
        let result = lights.listen(&RUNNING, |peer| {
            mdc_service::serve_lights(peer, &RUNNING, |command| output.command(command))
        });
        RUNNING.store(false, Ordering::Release);
        monitor
            .join()
            .map_err(|_| io::Error::other("Monitor thread failed"))??;
        result
    })
}

fn monitor_session(peer: &mut Pipe) -> io::Result<()> {
    mdc_service::serve_monitor(peer, &RUNNING, |publish| {
        board::watch(
            &crate::component("LibreHardwareMonitor-0.9.6.zip")?,
            publish,
        )
    })
}
