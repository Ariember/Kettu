//! Project only the requested rows, in the byte offsets used by GPUI.
//! Scrollback searches read plain text in pages and never construct cell objects.
use kettu_host_core::screen::{TerminalScreen, TerminalSize, page};
use napi::{Error, Result};
use napi_derive::napi;

#[napi]
pub struct NativeScreen {
    screen: TerminalScreen,
}

#[napi]
impl NativeScreen {
    #[napi(constructor)]
    pub fn new(cols: u16, rows: u16, history: u32) -> Self {
        Self {
            screen: TerminalScreen::new(
                TerminalSize::new(cols, rows),
                history.min(10_000) as usize,
            ),
        }
    }

    #[napi]
    pub fn write(&mut self, data: String) -> Vec<String> {
        self.screen.process_bytes(data.as_bytes());
        self.screen
            .take_pending_replies()
            .into_iter()
            .map(|bytes| String::from_utf8(bytes).expect("terminal replies are ASCII"))
            .collect()
    }

    #[napi]
    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.screen.resize(TerminalSize::new(cols, rows));
    }

    #[napi(getter)]
    pub fn base(&self) -> u32 {
        self.screen.base() as u32
    }

    #[napi]
    pub fn page(&self, start: u32, count: u32, styled: bool) -> Result<String> {
        serde_json::to_string(&page(&self.screen, start as usize, count as usize, styled))
            .map_err(|_| Error::from_reason("Could not encode terminal page"))
    }
}
