//! The voice panel's screen share: the share button beside the mutes, the strip under the top bar
//! with a small live picture while the screen is shared, and the notice when it could not be. Like
//! `panel_controls.rs` it depends only on gpui and gpui-component, so the preview binary draws the
//! same controls. What they show comes from `screen_share.rs`.

use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ImageSource, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent, MouseUpEvent, ObjectFit, ParentElement as _, RenderImage, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window, div, img, px, rgba,
    svg,
};
use gpui_component::{h_flex, v_flex};

use super::controls::ControlColors;

const ICON_SHARE: &str = "titlebar/screen-share.svg";
const ICON_SHARE_STOP: &str = "titlebar/screen-share-off.svg";
const ICON_ALERT: &str = "titlebar/alert-triangle.svg";
/// The live picture's box; the picture keeps its shape inside it.
const THUMBNAIL_WIDTH: f32 = 72.0;
const THUMBNAIL_HEIGHT: f32 = 45.0;

/// How the share button and the strip look.
#[derive(Clone)]
pub(crate) enum ShareLook {
    /// This call can't take a shared screen: no button.
    Hidden,
    Off,
    /// The system's picker is open.
    Picking,
    Sharing {
        /// What is shared ("Safari", "Whole display").
        title: SharedString,
        thumbnail: Option<Arc<RenderImage>>,
    },
}

impl std::fmt::Debug for ShareLook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Hidden => f.write_str("Hidden"),
            Self::Off => f.write_str("Off"),
            Self::Picking => f.write_str("Picking"),
            Self::Sharing { title, .. } => write!(f, "Sharing({title})"),
        }
    }
}

impl PartialEq for ShareLook {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Hidden, Self::Hidden)
            | (Self::Off, Self::Off)
            | (Self::Picking, Self::Picking) => true,
            (
                Self::Sharing { title, thumbnail },
                Self::Sharing {
                    title: other_title,
                    thumbnail: other_thumbnail,
                },
            ) => {
                title == other_title
                    && match (thumbnail, other_thumbnail) {
                        (Some(one), Some(other)) => Arc::ptr_eq(one, other),
                        (None, None) => true,
                        _ => false,
                    }
            }
            _ => false,
        }
    }
}

/// Why the screen could not be shared. `settings` offers System Settings, where macOS allows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ShareNotice {
    pub(crate) message: SharedString,
    pub(crate) settings: bool,
}

/// The share button, 28px and icon only like the mutes. It is lit while the screen is shared, in
/// the panel's own ink: red stays Hang up's and a mute's (panel.rs `state_color`).
pub(crate) fn share_button(
    look: &ShareLook,
    colors: ControlColors,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> Option<AnyElement> {
    let (icon, tooltip, lit) = match look {
        ShareLook::Hidden => return None,
        ShareLook::Off => (ICON_SHARE, "Share your screen", false),
        ShareLook::Picking => (ICON_SHARE, "Pick what to share", true),
        ShareLook::Sharing { .. } => (ICON_SHARE_STOP, "Stop sharing", true),
    };
    let wash = crate::app::window::native_modal_kit::UI_HOVER_WASH_ALPHA;
    let (fill, hover, border) = if lit {
        (
            colors.ink.opacity(0.26),
            colors.ink.opacity(0.26 + wash),
            colors.ink.opacity(0.42),
        )
    } else {
        (colors.raised, colors.ink.opacity(0.13), colors.border)
    };
    Some(
        clickable(div().id("voice-panel-share-screen"), tooltip, on_click)
            .size(px(28.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(crate::app::window::native_modal_kit::UI_RADIUS_SMALL))
            .border_1()
            .border_color(border)
            .bg(fill)
            .hover(move |this| this.bg(hover))
            .tooltip(move |window, cx| {
                crate::app::screenshot_mode::tooltip(tooltip).build(window, cx)
            })
            .child(svg().size(px(15.0)).path(icon).text_color(colors.text))
            .into_any_element(),
    )
}

/// A button that acts on the release over it, as the panel's other buttons do.
fn clickable(
    element: gpui::Stateful<gpui::Div>,
    label: &'static str,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let on_click = std::rc::Rc::new(on_click);
    element
        .role(gpui::Role::Button)
        .aria_label(SharedString::new_static(label))
        .cursor_default()
        .on_mouse_down(MouseButton::Left, |_: &MouseDownEvent, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .on_mouse_up(MouseButton::Left, {
            let on_click = on_click.clone();
            move |_: &MouseUpEvent, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
                on_click(window, cx);
            }
        })
        .on_a11y_action(gpui::AccessibleAction::Click, move |_, window, cx| {
            on_click(window, cx)
        })
}

/// Shown for as long as the screen is shared, whatever else the panel shows: the live picture,
/// "Sharing your screen" and what is shared.
pub(crate) fn share_strip(look: &ShareLook, colors: ControlColors) -> Option<AnyElement> {
    let ShareLook::Sharing { title, thumbnail } = look else {
        return None;
    };
    // Screenshot mode keeps what the user shares out of a picture of Ghostex.
    let thumbnail = thumbnail
        .clone()
        .filter(|_| !crate::app::screenshot_mode::screenshot_mode_on());
    Some(
        h_flex()
            .id("voice-panel-sharing")
            .role(gpui::Role::Status)
            .aria_label(SharedString::new_static("Sharing your screen"))
            .flex_shrink_0()
            .px(px(12.0))
            .py(px(7.0))
            .gap(px(10.0))
            .items_center()
            .border_b_1()
            .border_color(colors.border)
            .child(
                div()
                    .w(px(THUMBNAIL_WIDTH))
                    .h(px(THUMBNAIL_HEIGHT))
                    .flex_none()
                    .overflow_hidden()
                    .rounded(px(crate::app::window::native_modal_kit::UI_RADIUS_SMALL))
                    .border_1()
                    .border_color(colors.border)
                    .bg(colors.ink.opacity(0.08))
                    .children(thumbnail.map(|picture| {
                        img(ImageSource::Render(picture))
                            .size_full()
                            .object_fit(ObjectFit::Contain)
                    })),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(colors.text)
                            .child("Sharing your screen"),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.0))
                            .text_color(colors.muted)
                            .child(crate::app::screenshot_mode::masked_string(
                                title.to_string(),
                            )),
                    ),
            )
            .into_any_element(),
    )
}

/// Why the screen could not be shared, with the way out. The call goes on under it.
pub(crate) fn share_notice(
    notice: &ShareNotice,
    colors: ControlColors,
    on_settings: impl Fn(&mut Window, &mut App) + 'static,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let button = |element: gpui::Stateful<gpui::Div>| {
        element
            .h(px(26.0))
            .px(px(10.0))
            .flex()
            .items_center()
            .rounded(px(crate::app::window::native_modal_kit::UI_RADIUS_SMALL))
            .border_1()
            .border_color(colors.border)
            .bg(colors.raised)
            .hover(move |this| this.bg(colors.ink.opacity(0.13)))
            .text_size(px(12.0))
            .text_color(colors.text)
    };
    let mut buttons = h_flex().gap(px(6.0));
    if notice.settings {
        const LABEL: &str = "Open System Settings";
        buttons = buttons.child(
            button(clickable(
                div().id("voice-panel-share-settings"),
                LABEL,
                on_settings,
            ))
            .child(LABEL),
        );
    }
    const DISMISS: &str = "Dismiss";
    let buttons = buttons.child(
        button(clickable(
            div().id("voice-panel-share-dismiss"),
            DISMISS,
            on_dismiss,
        ))
        .child(DISMISS),
    );
    h_flex()
        .id("voice-panel-share-notice")
        .role(gpui::Role::Alert)
        .aria_label(notice.message.clone())
        .flex_shrink_0()
        .px(px(12.0))
        .py(px(9.0))
        .gap(px(8.0))
        .items_start()
        .border_b_1()
        .border_color(colors.border)
        .bg(rgba(0xfbbf2418))
        .child(
            div().flex_none().pt(px(1.0)).child(
                svg()
                    .size(px(14.0))
                    .path(ICON_ALERT)
                    .text_color(rgba(0xfbbf24ff)),
            ),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .line_height(px(17.0))
                        .text_color(colors.text)
                        .child(crate::app::screenshot_mode::masked_string(
                            notice.message.to_string(),
                        )),
                )
                .child(buttons),
        )
        .into_any_element()
}
