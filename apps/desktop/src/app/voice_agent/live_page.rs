//! A GPT-Live call on the Mac: the page that carries its sound and its shared screen straight to
//! OpenAI (`live_page.html`, hosted by native/macos/GpuiVoicePage.m), and the share button. gxserver
//! starts the session with the page's offer and keeps the captions and the tools
//! (`server/src/voice_agent/live.rs`, whose DECISION this follows). Elsewhere a GPT-Live call uses
//! the microphone and speaker of every other call and has no share button.
//!
//! CDXC:VoiceMode 2026-12-30 DECISION:
//! User: "do exactly the same screen sharing feature" as Vespin (https://github.com/stageinc/vespin). The button is a toggle beside the mutes: it opens the system's picker, and nothing is shared before a pick. While sharing, the panel shows a small live picture and "Sharing your screen", and the button stops it. Closing the picker without a pick changes nothing. Stopping leaves the call going; hanging up, a call that breaks, closing the window or macOS ending it stops the capture as well. Only the picture is shared, never sound.

use std::cell::{Cell, RefCell};

use gpui::{Bounds, Pixels, Window};
use serde_json::{Value, json};

use super::conversation::{VoiceMessage, VoicePhase, VoiceRow};
use crate::app::core::*;

/// Whether this build has the page.
pub(crate) const LIVE_PAGE_BUILT: bool = cfg!(target_os = "macos");

const HINT_ENDED: &str = "Screen sharing ended";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Share {
    #[default]
    Off,
    /// The system's picker is open.
    Picking,
    /// What is shared, as the system names it.
    On(String),
}

pub(crate) struct LivePage {
    view: RefCell<Option<view::View>>,
    frame: Cell<Option<(Bounds<Pixels>, f32)>>,
    /// The last `sound` command, so a caption does not send it again.
    sound: RefCell<Value>,
}

impl LivePage {
    /// Opens the page in `window`; `heard` gets each message it posts, on the main thread.
    fn open(window: &Window, heard: Box<dyn Fn(Value)>) -> Result<Self, String> {
        Ok(Self {
            view: RefCell::new(Some(view::View::new(window, heard)?)),
            frame: Cell::new(None),
            sound: RefCell::new(Value::Null),
        })
    }

    fn tell(&self, command: &Value) {
        if let Some(view) = self.view.borrow().as_ref() {
            view.evaluate(&format!("tell({command})"));
        }
    }

    /// Puts the shared screen's picture on `bounds` of the panel.
    pub(crate) fn place(&self, bounds: Bounds<Pixels>) {
        let frame = Some((bounds, crate::app::app_zoom::app_zoom()));
        if self.frame.replace(frame) == frame {
            return;
        }
        if let Some(view) = self.view.borrow().as_ref() {
            let points = |length: Pixels| crate::app::app_zoom::system_points(length.as_f32());
            view.set_frame(
                points(bounds.origin.x),
                points(bounds.origin.y),
                points(bounds.size.width),
                points(bounds.size.height),
            );
        }
    }

    /// Ends the microphone, the sound and the shared screen now, whoever still holds the page.
    pub(super) fn close(&self) {
        self.view.borrow_mut().take();
    }
}

/// What the page is told about the microphone and the speaker: a hold unmutes a muted Regular
/// call, and a push-to-talk call listens only while held.
fn sound(live: bool, muted: bool, push_to_talk: bool, talking: bool, heard: bool) -> Value {
    json!({
        "type": "sound",
        "microphone": live && (talking || !(muted || push_to_talk)),
        "voice": heard,
    })
}

impl GhostexGpuiApp {
    /// gxserver starts a GPT-Live call for this app's page.
    pub(super) fn open_voice_page(&mut self, cx: &mut gpui::Context<Self>) {
        let (Some(panel), Some(sender)) = (self.voice_agent.panel, self.voice_agent.link_sender())
        else {
            return;
        };
        let heard = Box::new(move |message| {
            let _ = sender.unbounded_send(VoiceMessage::Page(message));
        });
        let opened = panel
            .update(cx, |_, window, _| LivePage::open(window, heard))
            .unwrap_or_else(|error| Err(error.to_string()));
        match opened {
            Ok(page) => self.voice_agent.page = Some(std::rc::Rc::new(page)),
            Err(message) => self.fail_voice_agent("microphone", message),
        }
    }

    pub(super) fn tell_voice_page(&self, command: &Value) {
        if let Some(page) = &self.voice_agent.page {
            page.tell(command);
        }
    }

    /// Keeps the page's microphone and speaker in line with the panel's buttons.
    pub(super) fn sync_voice_page(&self) {
        let agent = &self.voice_agent;
        let Some(page) = &agent.page else {
            return;
        };
        let sound = sound(
            agent.phase == VoicePhase::Live,
            agent.muted,
            agent.push_to_talk,
            agent.talking,
            !agent.voice_muted && !agent.cut_off,
        );
        if *page.sound.borrow() != sound {
            page.tell(&sound);
            page.sound.replace(sound);
        }
    }

    pub(super) fn receive_voice_page(&mut self, message: &Value, cx: &mut gpui::Context<Self>) {
        let text = message["message"].as_str().unwrap_or_default();
        match message["type"].as_str().unwrap_or_default() {
            "offer" => self.send_voice_agent_link(message),
            "failed" => {
                let (code, text) = match (&message["microphone"], &message["denied"]) {
                    (Value::Bool(true), Value::Bool(true)) => (
                        "microphoneNotAllowed",
                        super::audio::AudioStartError::PermissionDenied.message(),
                    ),
                    (Value::Bool(true), _) => {
                        ("microphone", format!("The microphone didn't open: {text}"))
                    }
                    _ => ("connection", text.to_string()),
                };
                self.fail_voice_agent(code, text);
            }
            "share" => {
                let title = message["title"].as_str().unwrap_or_default();
                let on = message["on"] == true;
                let share = if on {
                    Share::On(title.to_string())
                } else {
                    Share::Off
                };
                let was_on = matches!(self.voice_agent.share, Share::On(_));
                self.voice_agent.share = share;
                if on != was_on {
                    self.send_voice_agent_frame(&json!({"type": "screenSharing", "sharing": on}));
                }
                if !text.is_empty() {
                    self.push_voice_agent_row(VoiceRow::Announcement {
                        text: format!("The screen couldn't be shared: {text}"),
                    });
                }
                if message["ended"] == true {
                    self.flash_voice_agent_hint(HINT_ENDED, cx);
                }
            }
            _ => {}
        }
    }

    /// The panel's share button.
    pub(crate) fn toggle_voice_agent_screen_share(&mut self, cx: &mut gpui::Context<Self>) {
        match self.voice_agent.share {
            _ if self.voice_agent.page.is_none() => return,
            Share::Off => {
                self.voice_agent.share = Share::Picking;
                self.tell_voice_page(&json!({"type": "share"}));
            }
            Share::Picking => return,
            Share::On(_) => self.tell_voice_page(&json!({"type": "stopSharing"})),
        }
        self.sync_voice_agent_panel(cx);
    }

    /// The panel is gone without the call being over (its main window was closed), and the page
    /// with it.
    pub(crate) fn voice_agent_window_closed(
        &mut self,
        window: gpui::WindowId,
        cx: &mut gpui::Context<Self>,
    ) {
        let panel = self.voice_agent.panel;
        if self.voice_agent.page.is_some() && panel.is_some_and(|panel| panel.window_id() == window)
        {
            self.hang_up_voice_agent(cx);
        }
    }
}

#[cfg(target_os = "macos")]
mod view {
    use std::ffi::{CStr, CString, c_char, c_void};

    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use serde_json::Value;

    unsafe extern "C" {
        fn GhostexGpuiVoicePageCreate(
            parent_view: *mut c_void,
            html: *const c_char,
            heard: extern "C" fn(*mut c_void, *const c_char),
            context: *mut c_void,
        ) -> *mut c_void;
        fn GhostexGpuiVoicePageEvaluate(handle: *mut c_void, script: *const c_char);
        fn GhostexGpuiVoicePageSetFrame(handle: *mut c_void, x: f64, y: f64, w: f64, h: f64);
        fn GhostexGpuiVoicePageDestroy(handle: *mut c_void);
    }

    type Heard = Box<dyn Fn(Value)>;

    extern "C" fn page_said(context: *mut c_void, message: *const c_char) {
        // Both outlive the call: the page speaks only between create and destroy, on the main
        // thread, with the box its `View` owns.
        let (heard, message) = unsafe { (&*context.cast::<Heard>(), CStr::from_ptr(message)) };
        if let Ok(message) = serde_json::from_slice(message.to_bytes()) {
            heard(message);
        }
    }

    pub(super) struct View {
        handle: *mut c_void,
        heard: *mut Heard,
    }

    impl View {
        pub(super) fn new(window: &gpui::Window, heard: Heard) -> Result<Self, String> {
            // gpui's own `Window::window_handle` is its app-level handle, so the trait is named.
            let parent = match HasWindowHandle::window_handle(window)
                .map_err(|error| error.to_string())?
                .as_raw()
            {
                RawWindowHandle::AppKit(handle) => handle.ns_view.as_ptr(),
                _ => return Err("the window has no AppKit view".to_string()),
            };
            let html =
                CString::new(include_str!("live_page.html")).map_err(|error| error.to_string())?;
            let heard = Box::into_raw(Box::new(heard));
            let handle = unsafe {
                GhostexGpuiVoicePageCreate(parent, html.as_ptr(), page_said, heard.cast())
            };
            if handle.is_null() {
                drop(unsafe { Box::from_raw(heard) });
                return Err("The call's page could not be opened.".to_string());
            }
            Ok(Self { handle, heard })
        }

        pub(super) fn evaluate(&self, script: &str) {
            if let Ok(script) = CString::new(script) {
                unsafe { GhostexGpuiVoicePageEvaluate(self.handle, script.as_ptr()) };
            }
        }

        pub(super) fn set_frame(&self, x: f64, y: f64, width: f64, height: f64) {
            unsafe { GhostexGpuiVoicePageSetFrame(self.handle, x, y, width, height) };
        }
    }

    impl Drop for View {
        fn drop(&mut self) {
            unsafe {
                GhostexGpuiVoicePageDestroy(self.handle);
                drop(Box::from_raw(self.heard));
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod view {
    pub(super) struct View;

    impl View {
        pub(super) fn new(
            _: &gpui::Window,
            _: Box<dyn Fn(serde_json::Value)>,
        ) -> Result<Self, String> {
            Err("This build has no page for GPT Live.".to_string())
        }

        pub(super) fn evaluate(&self, _: &str) {}

        pub(super) fn set_frame(&self, _: f64, _: f64, _: f64, _: f64) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_microphone_follows_mute_and_the_hold() {
        let open = |live, muted, push_to_talk, talking| {
            sound(live, muted, push_to_talk, talking, true)["microphone"] == true
        };
        assert!(open(true, false, false, false));
        assert!(
            !open(false, false, false, false),
            "not before the call is on"
        );
        assert!(!open(true, true, false, false));
        assert!(open(true, true, false, true), "a hold unmutes");
        assert!(!open(true, false, true, false));
        assert!(open(true, false, true, true));
    }
}
