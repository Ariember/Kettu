//! Windows power events and an idle-only sleep assertion for the desktop host.

use napi::Status;
use napi::bindgen_prelude::{Error, Result};
use napi::threadsafe_function::{ThreadsafeFunction, ThreadsafeFunctionCallMode};
use napi_derive::napi;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};
use windows_sys::Win32::System::Power::{
    DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, ES_CONTINUOUS, ES_SYSTEM_REQUIRED,
    PowerRegisterSuspendResumeNotification, PowerUnregisterSuspendResumeNotification,
    SetThreadExecutionState,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC, PBT_APMSUSPEND,
};

type Listener = ThreadsafeFunction<String, (), String, Status, false, true, 0>;
static NEXT: AtomicUsize = AtomicUsize::new(1);
static WATCHERS: LazyLock<Mutex<HashMap<usize, Listener>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

unsafe extern "system" fn power_changed(
    context: *const c_void,
    kind: u32,
    _setting: *const c_void,
) -> u32 {
    let event = match kind {
        PBT_APMSUSPEND => "suspend",
        PBT_APMRESUMEAUTOMATIC => "resume",
        _ => return 0,
    };
    // Use a key so an in-flight callback never dereferences a released monitor.
    if let Ok(watchers) = WATCHERS.lock()
        && let Some(listener) = watchers.get(&(context as usize))
    {
        listener.call(event.to_owned(), ThreadsafeFunctionCallMode::NonBlocking);
    }
    0
}

#[napi]
pub struct NativePowerMonitor {
    registration: isize,
    key: usize,
}

#[napi]
pub fn monitor_power(listener: Listener) -> Result<NativePowerMonitor> {
    let key = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut params = DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
        Callback: Some(power_changed),
        Context: key as *mut c_void,
    };
    let mut registration = std::ptr::null_mut();
    let mut monitor = NativePowerMonitor {
        registration: 0,
        key,
    };
    WATCHERS
        .lock()
        .map_err(|_| Error::from_reason("Power monitor unavailable"))?
        .insert(key, listener);
    // SAFETY: The OS copies the callback and opaque context during registration.
    let status = unsafe {
        PowerRegisterSuspendResumeNotification(
            DEVICE_NOTIFY_CALLBACK,
            std::ptr::from_mut(&mut params).cast(),
            &mut registration,
        )
    };
    if status != 0 {
        return Err(Error::from_reason(format!(
            "Power registration failed ({status})"
        )));
    }
    monitor.registration = registration as isize;
    Ok(monitor)
}

#[napi]
impl NativePowerMonitor {
    #[napi]
    pub fn close(&mut self) {
        if let Ok(mut watchers) = WATCHERS.lock() {
            watchers.remove(&self.key);
        }
        let registration = std::mem::take(&mut self.registration);
        if registration != 0 {
            // SAFETY: This is the owned subscription and it is unregistered once.
            unsafe { PowerUnregisterSuspendResumeNotification(registration) };
        }
    }
}

impl Drop for NativePowerMonitor {
    fn drop(&mut self) {
        self.close();
    }
}

#[napi]
pub fn set_idle_sleep_blocked(active: bool) -> Result<()> {
    let flags = if active {
        ES_CONTINUOUS | ES_SYSTEM_REQUIRED
    } else {
        ES_CONTINUOUS
    };
    // SAFETY: Calls run on the same Node thread. No display or away-mode flags.
    if unsafe { SetThreadExecutionState(flags) } == 0 {
        return Err(Error::from_reason("Windows idle sleep request failed"));
    }
    Ok(())
}
