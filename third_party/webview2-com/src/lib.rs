extern crate webview2_com_sys;
pub use webview2_com_sys::Microsoft;

#[macro_use]
extern crate webview2_com_macros;

mod callback;
mod options;
mod pwstr;

use std::{
    fmt,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use windows::{
    core::HRESULT,
    Win32::{
        Foundation::WAIT_FAILED,
        UI::WindowsAndMessaging::{self, MSG, MWMO_INPUTAVAILABLE, PM_REMOVE, QS_ALLINPUT, WM_QUIT},
    },
};

pub use callback::*;
pub use options::*;
pub use pwstr::*;

#[derive(Debug)]
pub enum Error {
    WindowsError(windows::core::Error),
    CallbackError(String),
    TaskCanceled,
    SendError,
}

impl std::error::Error for Error {}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl From<windows::core::Error> for Error {
    fn from(err: windows::core::Error) -> Self {
        Self::WindowsError(err)
    }
}

impl From<HRESULT> for Error {
    fn from(err: HRESULT) -> Self {
        Self::WindowsError(windows::core::Error::from(err))
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// The WebView2 threading model runs everything on the UI thread, including callbacks which it triggers
/// with `PostMessage`, and we're using this here because it's waiting for some async operations in WebView2
/// to finish before starting the main message loop. As long as there are no pending results in `rx`, it
/// will pump Window messages and check for a result after each message is dispatched.
///
/// `GetMessage` is a blocking call, so if we want to send results from another thread, senders from other
/// threads should "kick" the message loop after sending the result by calling `PostThreadMessage` with an
/// ignorable/unhandled message such as `WM_APP`.
///
/// The wait ends after [`pump_timeout`]: WebView2 sometimes never calls back, and an endless wait
/// here freezes the application's UI thread for good.
pub fn wait_with_pump<T>(rx: mpsc::Receiver<T>) -> Result<T> {
    wait_with_pump_for(rx, pump_timeout())
}

/// How long [`wait_with_pump`] waits for WebView2 before it gives up, unless
/// [`set_pump_timeout`] says otherwise.
pub const PUMP_TIMEOUT: Duration = Duration::from_secs(60);

static PUMP_TIMEOUT_MILLIS: AtomicU64 = AtomicU64::new(PUMP_TIMEOUT.as_millis() as u64);

/// How long [`wait_with_pump`] waits now.
pub fn pump_timeout() -> Duration {
    Duration::from_millis(PUMP_TIMEOUT_MILLIS.load(Ordering::Acquire))
}

/// Change how long later calls of [`wait_with_pump`] wait, on every thread.
pub fn set_pump_timeout(timeout: Duration) {
    PUMP_TIMEOUT_MILLIS.store(timeout.as_millis() as u64, Ordering::Release);
}

/// [`wait_with_pump`] with its own `timeout`, after which it returns [`Error::TaskCanceled`].
pub fn wait_with_pump_for<T>(rx: mpsc::Receiver<T>, timeout: Duration) -> Result<T> {
    let deadline = Instant::now() + timeout;
    let mut msg = MSG::default();

    loop {
        if let Ok(result) = rx.try_recv() {
            return Ok(result);
        }

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            // `wait_for_async_operation` panics when its callback finds the receiver gone, so a
            // late callback must still find it.
            std::mem::forget(rx);
            return Err(Error::TaskCanceled);
        }

        unsafe {
            if WindowsAndMessaging::PeekMessageA(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return Err(Error::TaskCanceled);
                }
                let _ = WindowsAndMessaging::TranslateMessage(&msg);
                WindowsAndMessaging::DispatchMessageA(&msg);
            } else {
                let wait = remaining.as_millis().clamp(1, 1_000) as u32;
                if WindowsAndMessaging::MsgWaitForMultipleObjectsEx(
                    None,
                    wait,
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                ) == WAIT_FAILED
                {
                    return Err(windows::core::Error::from_win32().into());
                }
            }
        }
    }
}
