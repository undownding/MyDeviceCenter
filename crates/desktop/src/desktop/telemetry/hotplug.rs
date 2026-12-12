//! Keep Windows Plug and Play callbacks short. The probe thread does all device I/O.
use super::ProbeRequest;
use std::{ffi::c_void, ptr, sync::mpsc::Sender};
use windows_sys::Win32::{
    Devices::{
        DeviceAndDriverInstallation::*, HumanInterfaceDevice::GUID_DEVINTERFACE_HID,
        Usb::GUID_DEVINTERFACE_USB_DEVICE,
    },
    System::Ioctl::GUID_DEVINTERFACE_VOLUME,
};

pub(super) struct Subscription {
    handle: HCMNOTIFICATION,
    context: *mut Sender<ProbeRequest>,
}

pub(super) fn subscribe(wake: &Sender<ProbeRequest>) -> Vec<Subscription> {
    // The USB device, its HID collections and a UF2 volume can arrive separately.
    [
        GUID_DEVINTERFACE_USB_DEVICE,
        GUID_DEVINTERFACE_HID,
        GUID_DEVINTERFACE_VOLUME,
    ]
    .into_iter()
    .filter_map(|class| {
        let mut filter = CM_NOTIFY_FILTER {
            cbSize: size_of::<CM_NOTIFY_FILTER>() as u32,
            FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE,
            ..Default::default()
        };
        filter.u.DeviceInterface.ClassGuid = class;
        let context = Box::into_raw(Box::new(wake.clone()));
        let mut handle = ptr::null_mut();
        // SAFETY: the boxed sender has a stable address until unregistration completes.
        let result = unsafe {
            CM_Register_Notification(&filter, context.cast(), Some(changed), &mut handle)
        };
        if result == CR_SUCCESS {
            Some(Subscription { handle, context })
        } else {
            // SAFETY: no callback was registered. Periodic probes remain active.
            unsafe { drop(Box::from_raw(context)) };
            None
        }
    })
    .collect()
}

unsafe extern "system" fn changed(
    _: HCMNOTIFICATION,
    context: *const c_void,
    action: CM_NOTIFY_ACTION,
    _: *const CM_NOTIFY_EVENT_DATA,
    _: u32,
) -> u32 {
    if matches!(
        action,
        CM_NOTIFY_ACTION_DEVICEINTERFACEARRIVAL | CM_NOTIFY_ACTION_DEVICEINTERFACEREMOVAL
    ) {
        // SAFETY: only subscribe registers this callback. Sender supports concurrent sends.
        let wake = unsafe { &*context.cast::<Sender<ProbeRequest>>() };
        let _ = wake.send(ProbeRequest::Usb);
    }
    0
}

impl Drop for Subscription {
    fn drop(&mut self) {
        // SAFETY: unregister on the owning thread, outside the callback. Windows waits
        // for outstanding callbacks. Keep the context alive if unregister ever fails.
        unsafe {
            if CM_Unregister_Notification(self.handle) == CR_SUCCESS {
                drop(Box::from_raw(self.context));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::telemetry::{Event, probe_loop};
    use std::{sync::mpsc, thread};

    #[test]
    #[ignore = "registers Windows PnP notifications and enumerates local devices"]
    fn interface_burst_refreshes_usb_and_rechecks_after_mount() {
        let (wake, requests) = mpsc::channel();
        let (events, results) = async_channel::bounded(4);
        let subscriptions = subscribe(&wake);
        assert_eq!(subscriptions.len(), 3);
        let worker = thread::spawn(move || probe_loop(requests, events, true));
        assert!(matches!(results.recv_blocking(), Ok(Event::Probe { .. })));
        for action in [
            CM_NOTIFY_ACTION_DEVICEINTERFACEREMOVAL,
            CM_NOTIFY_ACTION_DEVICEINTERFACEARRIVAL,
        ] {
            // SAFETY: simulate notifications locally while the registered context is live.
            let sub = &subscriptions[0];
            unsafe { changed(sub.handle, sub.context.cast(), action, ptr::null(), 0) };
        }
        assert!(matches!(results.recv_blocking(), Ok(Event::Usb { .. })));
        assert!(matches!(results.recv_blocking(), Ok(Event::Usb { .. })));
        drop(subscriptions);
        drop(wake);
        worker.join().unwrap();
        assert!(results.is_closed());
        assert!(results.is_empty());
    }
}
