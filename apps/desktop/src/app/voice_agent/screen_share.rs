//! Sharing the screen with the voice agent during a call: the panel's share button, what the panel
//! shows of a running share, and what gxserver is told. The picker and the pictures are macOS's
//! (`screen_share_mac.rs`); gxserver gives them to the model
//! (`server/src/voice_agent/shared_screen.rs`, whose DECISION this follows).
//!
//! CDXC:VoiceMode 2026-12-30 DECISION:
//! User: "do exactly the same screen sharing feature" as Vespin (https://github.com/stageinc/vespin). The button is a toggle beside the mutes: it opens the system's picker, and nothing is shared before a pick. While sharing, the panel shows a small live picture and "Sharing your screen", and the button stops it. Closing the picker without a pick changes nothing. Stopping leaves the call going; hanging up, a call that breaks, closing the window or macOS ending it stops the capture as well. Only the picture is shared, never sound.
//! CDXC:VoiceMode 2026-12-30 WHY:
//! A pick can come after the share it was for is gone (the call ended while the picker was open), so every capture has a number and only the newest one's events count.

use std::sync::Arc;

use gpui::{RenderImage, SharedString};
use serde_json::{Value, json};

use super::conversation::{VoiceMessage, VoicePhase};
use super::panel::share::{ShareLook, ShareNotice};
use crate::app::core::*;

/// Whether this build can capture a screen for a call (macOS only so far).
pub(crate) const SCREEN_SHARE_BUILT: bool = cfg!(target_os = "macos");

const PERMISSION_NOTICE: &str = "macOS didn't let Ghostex see the screen. Allow Ghostex under Screen & System Audio Recording, then share again.";
const HINT_ENDED: &str = "Screen sharing ended";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) enum ShareKind {
    Window,
    App,
    Display,
}

/// What the user picked. `name` is the app's, when the system says it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ShareSource {
    pub(crate) kind: ShareKind,
    pub(crate) name: Option<String>,
}

impl ShareSource {
    /// "Safari", "All windows of Safari", "Whole display": the panel's second line.
    fn title(&self) -> String {
        match (self.kind, &self.name) {
            (ShareKind::Window, Some(name)) => name.clone(),
            (ShareKind::Window, None) => "One window".to_string(),
            (ShareKind::App, Some(name)) => format!("All windows of {name}"),
            (ShareKind::App, None) => "All windows of one app".to_string(),
            (ShareKind::Display, _) => "Whole display".to_string(),
        }
    }

    fn frame(&self) -> Value {
        let kind = match self.kind {
            ShareKind::Window => "window",
            ShareKind::App => "app",
            ShareKind::Display => "display",
        };
        json!({ "kind": kind, "name": self.name })
    }
}

/// What a capture reports, in this order: one of the endings, or `Started` with pictures after it
/// and then an ending.
pub(crate) enum ShareEvent {
    /// The user picked `ShareSource` and its capture runs.
    Started(ShareSource),
    Picture {
        /// The `screenFrame` for gxserver, as JSON text.
        frame: String,
        thumbnail: Option<Arc<RenderImage>>,
    },
    /// The picker was closed without a pick.
    Canceled,
    /// The system refuses Ghostex the screen.
    Denied,
    Failed(String),
    /// The shared window closed, or the user stopped it from the system's own indicator.
    Ended,
}

/// A capture that waits for the user's pick or runs. Dropping it ends it, and a pick that comes
/// later starts nothing.
pub(crate) trait Capture {
    /// Shows the system's picker (again).
    fn show_picker(&self);
}

/// What goes to gxserver.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ShareSend {
    Frame(Value),
    /// A picture: only the newest one matters when the connection is slow.
    Picture(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum ShareState {
    #[default]
    Off,
    /// The picker is open.
    Picking,
    Sharing(ShareSource),
}

/// The call's screen share.
#[derive(Default)]
pub(crate) struct ScreenShare {
    state: ShareState,
    /// The number of the newest capture.
    asked: u64,
    capture: Option<Box<dyn Capture>>,
    thumbnail: Option<Arc<RenderImage>>,
    /// Thumbnails no longer shown, to be dropped from the windows that drew them.
    retired: Vec<Arc<RenderImage>>,
    notice: Option<ShareNotice>,
}

/// A capture's id in the frames to gxserver.
pub(super) fn share_id(asked: u64) -> String {
    format!("share-{asked}")
}

impl ScreenShare {
    /// The share button: opens the picker, shows it again while it is open, or stops the share.
    /// `start` makes the capture with the number its events come back with.
    fn press(
        &mut self,
        start: impl FnOnce(u64) -> Result<Box<dyn Capture>, String>,
    ) -> Option<ShareSend> {
        match self.state {
            ShareState::Off => {
                self.notice = None;
                self.asked += 1;
                match start(self.asked) {
                    Ok(capture) => {
                        capture.show_picker();
                        self.capture = Some(capture);
                        self.state = ShareState::Picking;
                    }
                    Err(message) => self.notice = Some(failed_notice(&message)),
                }
                None
            }
            ShareState::Picking => {
                if let Some(capture) = &self.capture {
                    capture.show_picker();
                }
                None
            }
            ShareState::Sharing(_) => self.stop(),
        }
    }

    /// Ends the capture, or the wait for a pick. Answers what gxserver is told: nothing when
    /// nothing was shared.
    fn stop(&mut self) -> Option<ShareSend> {
        self.capture = None;
        self.retired.extend(self.thumbnail.take());
        match std::mem::take(&mut self.state) {
            ShareState::Sharing(_) => Some(ShareSend::Frame(json!({
                "type": "screenShare",
                "state": "stopped",
                "id": share_id(self.asked),
            }))),
            ShareState::Off | ShareState::Picking => None,
        }
    }

    /// Takes an event of the capture numbered `asked`; one of an older capture is ignored.
    fn receive(&mut self, asked: u64, event: ShareEvent) -> Option<ShareSend> {
        if asked != self.asked || self.state == ShareState::Off {
            return None;
        }
        match event {
            ShareEvent::Started(source) if self.state == ShareState::Picking => {
                let frame = json!({
                    "type": "screenShare",
                    "state": "started",
                    "id": share_id(asked),
                    "source": source.frame(),
                });
                self.state = ShareState::Sharing(source);
                Some(ShareSend::Frame(frame))
            }
            ShareEvent::Picture { frame, thumbnail }
                if matches!(self.state, ShareState::Sharing(_)) =>
            {
                if thumbnail.is_some() {
                    self.retired
                        .extend(std::mem::replace(&mut self.thumbnail, thumbnail));
                }
                Some(ShareSend::Picture(frame))
            }
            ShareEvent::Started(_) | ShareEvent::Picture { .. } => None,
            ShareEvent::Canceled | ShareEvent::Ended => self.stop(),
            ShareEvent::Denied => {
                self.notice = Some(ShareNotice {
                    message: PERMISSION_NOTICE.into(),
                    settings: true,
                });
                self.stop()
            }
            ShareEvent::Failed(message) => {
                self.notice = Some(failed_notice(&message));
                self.stop()
            }
        }
    }

    pub(super) fn sharing(&self) -> bool {
        matches!(self.state, ShareState::Sharing(_))
    }

    /// What the panel draws. `offered`: this call can take a shared screen.
    pub(super) fn look(&self, offered: bool) -> ShareLook {
        match &self.state {
            _ if !offered => ShareLook::Hidden,
            ShareState::Off => ShareLook::Off,
            ShareState::Picking => ShareLook::Picking,
            ShareState::Sharing(source) => ShareLook::Sharing {
                title: source.title().into(),
                thumbnail: self.thumbnail.clone(),
            },
        }
    }

    pub(super) fn notice(&self) -> Option<ShareNotice> {
        self.notice.clone()
    }
}

fn failed_notice(message: &str) -> ShareNotice {
    let message = message.trim();
    ShareNotice {
        message: SharedString::from(if message.is_empty() {
            "The screen couldn't be shared.".to_string()
        } else {
            format!("The screen couldn't be shared: {message}")
        }),
        settings: false,
    }
}

impl GhostexGpuiApp {
    /// The panel's share button.
    pub(crate) fn toggle_voice_agent_screen_share(&mut self, cx: &mut gpui::Context<Self>) {
        if self.voice_agent.phase != VoicePhase::Live || !self.voice_agent.takes_screen {
            return;
        }
        let Some(sender) = self.voice_agent.link_sender() else {
            return;
        };
        let send = self.voice_agent.screen.press(|asked| {
            start_capture(
                asked,
                Box::new(move |event| {
                    let _ = sender.unbounded_send(VoiceMessage::Screen { asked, event });
                }),
            )
        });
        self.send_voice_agent_screen(send, cx);
        self.sync_voice_agent_panel(cx);
    }

    /// Ends the screen share, if there is one; the call goes on.
    pub(super) fn stop_voice_agent_screen_share(&mut self, cx: &mut gpui::Context<Self>) {
        let send = self.voice_agent.screen.stop();
        self.send_voice_agent_screen(send, cx);
    }

    pub(super) fn receive_voice_agent_screen(
        &mut self,
        asked: u64,
        event: ShareEvent,
        cx: &mut gpui::Context<Self>,
    ) {
        let picture = matches!(event, ShareEvent::Picture { .. });
        let was_sharing = self.voice_agent.screen.sharing();
        let ended = matches!(event, ShareEvent::Ended);
        let send = self.voice_agent.screen.receive(asked, event);
        self.send_voice_agent_screen(send, cx);
        if picture {
            // Two a second: only the panel is drawn again, not the main window behind it.
            self.refresh_voice_agent_panel(cx);
            return;
        }
        if ended && was_sharing && !self.voice_agent.screen.sharing() {
            self.flash_voice_agent_hint(HINT_ENDED, cx);
        }
        self.sync_voice_agent_panel(cx);
    }

    /// Closes the notice about a share that could not start.
    pub(crate) fn dismiss_voice_agent_share_notice(&mut self, cx: &mut gpui::Context<Self>) {
        self.voice_agent.screen.notice = None;
        self.sync_voice_agent_panel(cx);
    }

    /// The panel is gone without the call being over (its main window was closed): nothing would
    /// show anymore that the screen is shared, so the share ends.
    pub(crate) fn voice_agent_window_closed(
        &mut self,
        window: gpui::WindowId,
        cx: &mut gpui::Context<Self>,
    ) {
        if self
            .voice_agent
            .panel
            .is_some_and(|panel| panel.window_id() == window)
        {
            self.stop_voice_agent_screen_share(cx);
        }
    }

    fn send_voice_agent_screen(&mut self, send: Option<ShareSend>, cx: &mut gpui::Context<Self>) {
        match send {
            Some(ShareSend::Frame(frame)) => {
                self.send_voice_agent_frame(&frame);
            }
            Some(ShareSend::Picture(frame)) => self.send_voice_agent_picture(frame),
            None => {}
        }
        if !self.voice_agent.screen.sharing() {
            self.drop_waiting_voice_agent_picture();
        }
        let retired = std::mem::take(&mut self.voice_agent.screen.retired);
        if !retired.is_empty() {
            // Once no window is being drawn: the one that is would keep its copy.
            cx.defer(move |cx| {
                for image in retired {
                    cx.drop_image(image, None);
                }
            });
        }
    }
}

#[cfg(target_os = "macos")]
fn start_capture(
    asked: u64,
    events: Box<dyn Fn(ShareEvent) + Send + Sync>,
) -> Result<Box<dyn Capture>, String> {
    Ok(Box::new(super::screen_share_mac::MacScreenShare::new(
        share_id(asked),
        events,
    )))
}

#[cfg(not(target_os = "macos"))]
fn start_capture(
    _asked: u64,
    _events: Box<dyn Fn(ShareEvent) + Send + Sync>,
) -> Result<Box<dyn Capture>, String> {
    Err("This computer can't share its screen with a call yet.".to_string())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;

    /// A capture that only counts: how often its picker was shown, and whether it still runs.
    #[derive(Clone, Default)]
    struct Fake {
        shown: Rc<Cell<u32>>,
        running: Rc<Cell<bool>>,
    }

    struct FakeCapture(Fake);

    impl Capture for FakeCapture {
        fn show_picker(&self) {
            self.0.shown.set(self.0.shown.get() + 1);
        }
    }

    impl Drop for FakeCapture {
        fn drop(&mut self) {
            self.0.running.set(false);
        }
    }

    impl Fake {
        fn press(&self, share: &mut ScreenShare) -> Option<ShareSend> {
            share.press(|_| {
                self.running.set(true);
                Ok(Box::new(FakeCapture(self.clone())))
            })
        }
    }

    fn safari() -> ShareSource {
        ShareSource {
            kind: ShareKind::Window,
            name: Some("Safari".to_string()),
        }
    }

    fn thumbnail() -> Option<Arc<RenderImage>> {
        Some(Arc::new(RenderImage::new(vec![image::Frame::new(
            image::RgbaImage::new(2, 2),
        )])))
    }

    fn picture() -> ShareEvent {
        ShareEvent::Picture {
            frame: "picture".to_string(),
            thumbnail: thumbnail(),
        }
    }

    /// A share of Safari's window that runs.
    fn sharing() -> (ScreenShare, Fake) {
        let (mut share, fake) = (ScreenShare::default(), Fake::default());
        fake.press(&mut share);
        share.receive(1, ShareEvent::Started(safari()));
        (share, fake)
    }

    fn stopped(id: &str) -> Option<ShareSend> {
        Some(ShareSend::Frame(
            json!({"type": "screenShare", "state": "stopped", "id": id}),
        ))
    }

    #[test]
    fn sharing_starts_only_once_something_was_picked() {
        let (mut share, fake) = (ScreenShare::default(), Fake::default());
        assert_eq!(fake.press(&mut share), None, "the picker opens");
        assert_eq!(fake.shown.get(), 1);
        assert_eq!(share.look(true), ShareLook::Picking);
        assert_eq!(
            share.receive(1, picture()),
            None,
            "nothing goes out before a pick"
        );
        assert_eq!(
            share.receive(1, ShareEvent::Started(safari())),
            Some(ShareSend::Frame(json!({
                "type": "screenShare",
                "state": "started",
                "id": "share-1",
                "source": {"kind": "window", "name": "Safari"},
            })))
        );
        assert_eq!(
            share.receive(1, picture()),
            Some(ShareSend::Picture("picture".to_string()))
        );
        let ShareLook::Sharing { title, thumbnail } = share.look(true) else {
            panic!("the panel shows the share");
        };
        assert_eq!(title.as_ref(), "Safari");
        assert!(thumbnail.is_some());
        assert_eq!(share.look(false), ShareLook::Hidden);
    }

    #[test]
    fn closing_the_picker_changes_nothing() {
        let (mut share, fake) = (ScreenShare::default(), Fake::default());
        fake.press(&mut share);
        assert_eq!(share.receive(1, ShareEvent::Canceled), None);
        assert_eq!(share.look(true), ShareLook::Off);
        assert_eq!(share.notice(), None);
        assert!(!fake.running.get());
    }

    #[test]
    fn a_second_press_while_picking_shows_the_picker_again() {
        let (mut share, fake) = (ScreenShare::default(), Fake::default());
        fake.press(&mut share);
        fake.press(&mut share);
        assert_eq!(fake.shown.get(), 2);
        assert_eq!(share.asked, 1, "it is the same share");
    }

    #[test]
    fn the_button_stops_the_capture_and_tells_gxserver() {
        let (mut share, fake) = sharing();
        share.receive(1, picture());
        assert_eq!(fake.press(&mut share), stopped("share-1"));
        assert!(!fake.running.get());
        assert_eq!(share.look(true), ShareLook::Off);
        assert_eq!(share.retired.len(), 1, "its thumbnail goes too");
        assert_eq!(
            share.receive(1, picture()),
            None,
            "a picture already on its way is dropped"
        );
    }

    #[test]
    fn every_other_ending_stops_the_capture_too() {
        // The call ends or its window closes.
        let (mut share, fake) = sharing();
        assert_eq!(share.stop(), stopped("share-1"));
        assert!(!fake.running.get());
        // The shared window closes, or the user stops it from the system's indicator.
        let (mut share, fake) = sharing();
        assert_eq!(share.receive(1, ShareEvent::Ended), stopped("share-1"));
        assert!(!fake.running.get());
        // The whole call state goes.
        let (share, fake) = sharing();
        drop(share);
        assert!(!fake.running.get());
    }

    #[test]
    fn a_pick_after_the_call_ended_starts_nothing() {
        let (mut share, fake) = (ScreenShare::default(), Fake::default());
        fake.press(&mut share);
        assert_eq!(share.stop(), None);
        assert!(!fake.running.get());
        assert_eq!(share.receive(1, ShareEvent::Started(safari())), None);
        assert_eq!(share.look(true), ShareLook::Off);
        // Nor does the first share's late pick count for the next one.
        fake.press(&mut share);
        assert_eq!(share.receive(1, ShareEvent::Started(safari())), None);
        assert_eq!(share.look(true), ShareLook::Picking);
    }

    #[test]
    fn a_refused_share_says_where_to_allow_it() {
        let (mut share, fake) = (ScreenShare::default(), Fake::default());
        fake.press(&mut share);
        assert_eq!(share.receive(1, ShareEvent::Denied), None);
        assert!(!fake.running.get());
        let notice = share.notice().expect("a notice");
        assert!(notice.settings, "it opens System Settings");
        assert!(notice.message.contains("Screen & System Audio Recording"));
        fake.press(&mut share);
        assert_eq!(share.notice(), None, "trying again clears it");
        share.receive(2, ShareEvent::Failed("No display.".to_string()));
        let notice = share.notice().expect("a notice");
        assert!(!notice.settings);
        assert!(notice.message.contains("No display."));
    }
}
