#[cfg(windows)]
use crossbeam_channel::{Sender, TrySendError, bounded};
use dpi::PhysicalSize;
use servo::{RenderingContext, SoftwareRenderingContext};
#[cfg(windows)]
use std::time::Instant;
use std::{fs::File, io, rc::Rc};

// On Windows a channel timeout for one display interval can sleep for two
// scheduler ticks. Rust's thread::sleep uses a high-resolution waitable timer.
// Wake the same selector as Servo, leaving it interruptible for input and I/O.
#[cfg(windows)]
pub(crate) struct FrameClock {
    wake: Sender<()>,
    timer: Option<Sender<Instant>>,
    due: Option<Instant>,
}

#[cfg(windows)]
impl FrameClock {
    pub(crate) fn new(wake: Sender<()>) -> Self {
        Self {
            wake,
            timer: None,
            due: None,
        }
    }

    pub(crate) fn arm(&mut self, deadline: Instant) -> Result<(), &'static str> {
        let now = Instant::now();
        if deadline <= now || self.due.is_some_and(|due| due > now) {
            return Ok(());
        }
        let timer = match &self.timer {
            Some(timer) => timer,
            None => {
                let (tx, rx) = bounded::<Instant>(1);
                let wake = self.wake.clone();
                std::thread::Builder::new()
                    .name("servo-frame-clock".into())
                    .spawn(move || {
                        while let Ok(due) = rx.recv() {
                            std::thread::sleep(due.saturating_duration_since(Instant::now()));
                            let _ = wake.try_send(());
                        }
                    })
                    .map_err(|_| "request_failed")?;
                self.timer.insert(tx)
            }
        };
        match timer.try_send(deadline) {
            Ok(()) => self.due = Some(deadline),
            Err(TrySendError::Full(_)) => {}
            Err(TrySendError::Disconnected(_)) => return Err("request_failed"),
        }
        Ok(())
    }
}

// Servo writes some page-controlled diagnostics to stdout. Detach the inherited
// pipe before starting any browser threads, so these can never become IPC.
#[cfg(windows)]
pub(crate) fn take_output() -> io::Result<File> {
    use std::os::windows::io::{AsHandle, AsRawHandle, IntoRawHandle};
    use windows_sys::Win32::System::Console::{STD_OUTPUT_HANDLE, SetStdHandle};

    let output = io::stdout().as_handle().try_clone_to_owned()?;
    let sink = File::create("NUL")?;
    // SAFETY: The process standard handle retains the file for its lifetime.
    if unsafe { SetStdHandle(STD_OUTPUT_HANDLE, sink.as_raw_handle()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let _ = sink.into_raw_handle();
    Ok(output.into())
}

#[cfg(unix)]
pub(crate) fn take_output() -> io::Result<File> {
    use std::os::fd::{AsFd, AsRawFd};
    let output = io::stdout().as_fd().try_clone_to_owned()?;
    let sink = File::create("/dev/null")?;
    // SAFETY: Both descriptors are valid and no other threads have started.
    if unsafe { libc::dup2(sink.as_raw_fd(), libc::STDOUT_FILENO) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(output.into())
}

pub(crate) struct Graphics {
    pub context: Rc<dyn RenderingContext>,
    #[cfg(windows)]
    _device_window: Option<DeviceWindow>,
}

impl Graphics {
    pub(crate) fn new(size: PhysicalSize<u32>) -> Result<Self, &'static str> {
        #[cfg(windows)]
        {
            if let Some(device) = DeviceWindow::new()
                && let Some(context) = device.offscreen(size)
            {
                return Ok(Self {
                    context,
                    _device_window: Some(device),
                });
            }
            // Driver-less Windows VMs can still render through ANGLE's WARP device.
            eprintln!("Servo hardware context unavailable, using WARP");
        }
        let context = SoftwareRenderingContext::new(size).map_err(|_| "agent_unavailable")?;
        Ok(Self {
            context: Rc::new(context),
            #[cfg(windows)]
            _device_window: None,
        })
    }
}

// ANGLE needs a native display surface to acquire a hardware context. This
// one-pixel device window never becomes visible or attaches to a GPUI window.
// Only Servo's separate framebuffer receives page pixels.
#[cfg(windows)]
struct DeviceWindow(windows_sys::Win32::Foundation::HWND);

#[cfg(windows)]
impl DeviceWindow {
    fn new() -> Option<Self> {
        use std::ptr::{null, null_mut};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
        };
        // SAFETY: STATIC is a system class. This thread owns the unparented window.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                windows_sys::core::w!("STATIC"),
                null(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            )
        };
        (!hwnd.is_null()).then(|| Self(hwnd))
    }

    fn offscreen(&self, size: PhysicalSize<u32>) -> Option<Rc<dyn RenderingContext>> {
        use raw_window_handle::{DisplayHandle, Win32WindowHandle, WindowHandle};
        use servo::WindowRenderingContext;
        let handle = Win32WindowHandle::new(std::num::NonZeroIsize::new(self.0 as isize)?);
        // SAFETY: Graphics keeps the device window alive past its rendering context.
        let window = unsafe { WindowHandle::borrow_raw(handle.into()) };
        let gpu = Rc::new(
            WindowRenderingContext::new(DisplayHandle::windows(), window, PhysicalSize::new(1, 1))
                .ok()?,
        );
        Some(Rc::new(gpu.offscreen_context(size)))
    }
}

#[cfg(windows)]
impl Drop for DeviceWindow {
    fn drop(&mut self) {
        // SAFETY: The device window was created and is released on the renderer thread.
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(self.0) };
    }
}
