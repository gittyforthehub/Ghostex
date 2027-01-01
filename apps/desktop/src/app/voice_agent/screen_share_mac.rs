//! The screen share's picker and pictures on macOS: `native/macos/GpuiVoiceScreenShare.m`
//! (`SCContentSharingPicker` and `SCStream`).

use std::ffi::{CStr, c_char, c_void};
use std::sync::Arc;

use base64::Engine as _;
use gpui::RenderImage;
use serde_json::json;

use super::screen_share::{Capture, ShareEvent, ShareKind, ShareSource};

type Events = Box<dyn Fn(ShareEvent) + Send + Sync>;

/// What the capture's queue calls back into; released by the capture once it is over.
struct Context {
    id: String,
    events: Events,
}

/// A share that waits for the user's pick or runs. Made, used and dropped on the main thread.
pub(super) struct MacScreenShare {
    handle: *mut c_void,
}

mod ffi {
    use std::ffi::{c_char, c_void};

    pub(super) type Event = extern "C" fn(*mut c_void, i32, i32, *const c_char);
    pub(super) type Frame =
        extern "C" fn(*mut c_void, *const u8, usize, f64, f64, *const u8, u32, u32);
    pub(super) type Release = extern "C" fn(*mut c_void);

    unsafe extern "C" {
        pub(super) fn GhostexVoiceScreenShareCreate(
            context: *mut c_void,
            event: Event,
            frame: Frame,
            release: Release,
        ) -> *mut c_void;
        pub(super) fn GhostexVoiceScreenShareShowPicker(handle: *mut c_void);
        pub(super) fn GhostexVoiceScreenShareStop(handle: *mut c_void);
    }
}

impl MacScreenShare {
    /// `id` is the share's in the frames to gxserver.
    pub(super) fn new(id: String, events: Events) -> Self {
        let context = Box::into_raw(Box::new(Context { id, events }));
        let handle = unsafe {
            ffi::GhostexVoiceScreenShareCreate(context.cast(), on_event, on_frame, on_release)
        };
        Self { handle }
    }
}

impl Capture for MacScreenShare {
    fn show_picker(&self) {
        unsafe { ffi::GhostexVoiceScreenShareShowPicker(self.handle) };
    }
}

impl Drop for MacScreenShare {
    fn drop(&mut self) {
        unsafe { ffi::GhostexVoiceScreenShareStop(self.handle) };
    }
}

extern "C" fn on_release(context: *mut c_void) {
    drop(unsafe { Box::from_raw(context.cast::<Context>()) });
}

extern "C" fn on_event(context: *mut c_void, event: i32, kind: i32, text: *const c_char) {
    let context = unsafe { &*context.cast::<Context>() };
    let text = unsafe { CStr::from_ptr(text) }
        .to_string_lossy()
        .into_owned();
    if let Some(event) = share_event(event, kind, text) {
        (context.events)(event);
    }
}

/// The numbers are the enums at the top of GpuiVoiceScreenShare.m.
fn share_event(event: i32, kind: i32, text: String) -> Option<ShareEvent> {
    Some(match event {
        0 => ShareEvent::Started(ShareSource {
            kind: match kind {
                0 => ShareKind::Window,
                1 => ShareKind::App,
                _ => ShareKind::Display,
            },
            name: Some(text).filter(|name| !name.trim().is_empty()),
        }),
        1 => ShareEvent::Canceled,
        2 => ShareEvent::Denied,
        3 => ShareEvent::Failed(text),
        4 => ShareEvent::Ended,
        _ => return None,
    })
}

extern "C" fn on_frame(
    context: *mut c_void,
    jpeg: *const u8,
    length: usize,
    x: f64,
    y: f64,
    thumbnail: *const u8,
    width: u32,
    height: u32,
) {
    let context = unsafe { &*context.cast::<Context>() };
    let jpeg = unsafe { std::slice::from_raw_parts(jpeg, length) };
    let pixels =
        unsafe { std::slice::from_raw_parts(thumbnail, width as usize * height as usize * 4) };
    (context.events)(ShareEvent::Picture {
        frame: frame_text(&context.id, jpeg, x, y),
        thumbnail: image::RgbaImage::from_raw(width, height, pixels.to_vec())
            .map(|pixels| Arc::new(RenderImage::new(vec![image::Frame::new(pixels)]))),
    });
}

fn frame_text(id: &str, jpeg: &[u8], x: f64, y: f64) -> String {
    let pointer = (x >= 0.0 && y >= 0.0).then_some([x, y]);
    json!({
        "type": "screenFrame",
        "id": id,
        "jpeg": base64::engine::general_purpose::STANDARD.encode(jpeg),
        "pointer": pointer,
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_carries_the_pointer_only_while_it_is_over_the_share() {
        let frame = |x, y| -> serde_json::Value {
            serde_json::from_str(&frame_text("share-1", b"jpeg", x, y)).unwrap()
        };
        assert_eq!(
            frame(0.25, 0.5),
            json!({"type": "screenFrame", "id": "share-1", "jpeg": "anBlZw==", "pointer": [0.25, 0.5]})
        );
        assert_eq!(frame(-1.0, -1.0)["pointer"], serde_json::Value::Null);
    }

    /// The bridge itself, without showing the picker: dropping the share releases its context.
    #[test]
    fn a_dropped_share_lets_go_of_its_callbacks() {
        let held = Arc::new(());
        let kept = held.clone();
        let share = MacScreenShare::new(
            "share-1".to_string(),
            Box::new(move |_| {
                let _ = &kept;
            }),
        );
        assert_eq!(Arc::strong_count(&held), 2);
        drop(share);
        for _ in 0..200 {
            if Arc::strong_count(&held) == 1 {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the callbacks are still held");
    }
}
