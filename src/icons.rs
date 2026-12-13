//! Flat 2D SVG icons for Chroma chrome, embedded at compile time.
//! Source files live in `assets/icons/` (see scripts/gen_icons.py).

use gpui::{Hsla, IntoElement, ParentElement as _, Styled as _, Svg, px, svg};

macro_rules! icon_const {
    ($name:ident, $file:literal) => {
        pub const $name: &[u8] = include_bytes!(concat!("../assets/icons/", $file));
    };
}

icon_const!(LOGO, "logo.svg");
icon_const!(LOGO_COLOR, "logo-color.svg");
icon_const!(BACK, "chev-left.svg");
icon_const!(FORWARD, "chev-right.svg");
icon_const!(CHEV_DOWN, "chev-down.svg");
icon_const!(CHEV_UP, "chev-up.svg");
icon_const!(RELOAD, "reload.svg");
icon_const!(STOP, "stop-fill.svg");
icon_const!(HOME, "home.svg");
icon_const!(PLUS, "plus.svg");
icon_const!(MINUS, "minus.svg");
icon_const!(CLOSE, "close.svg");
icon_const!(SEARCH, "search.svg");
icon_const!(SETTINGS, "sliders.svg");
icon_const!(DOWNLOAD, "download.svg");
icon_const!(STAR, "star.svg");
icon_const!(STAR_FILL, "star-fill.svg");
icon_const!(LOCK, "lock.svg");
icon_const!(SHIELD, "shield.svg");
icon_const!(TABS, "tabs.svg");
icon_const!(MENU, "menu.svg");
icon_const!(TRASH, "trash.svg");
icon_const!(EDIT, "edit.svg");
icon_const!(GLOBE, "globe.svg");
icon_const!(CODE, "code.svg");
icon_const!(ACTIVITY, "activity.svg");
icon_const!(FILECODE, "filecode.svg");
icon_const!(CLOCK, "clock.svg");
icon_const!(BOOKMARK, "bookmark.svg");
icon_const!(EYE, "eye.svg");
icon_const!(CHECK, "check.svg");
icon_const!(ALERT, "alert.svg");
icon_const!(COPY, "copy.svg");
icon_const!(EXTERNAL, "external.svg");
icon_const!(RESEND, "resend.svg");
icon_const!(BAN, "ban.svg");
icon_const!(SAVE, "save.svg");
icon_const!(FOLDER, "folder.svg");
icon_const!(MOON, "moon.svg");
icon_const!(SUN, "sun.svg");
icon_const!(BOOK, "book.svg");
icon_const!(PIN, "pin.svg");
icon_const!(USER, "user.svg");
icon_const!(USER_OFF, "user-off.svg");
icon_const!(INFO, "info.svg");
icon_const!(LAYOUT, "layout.svg");
icon_const!(LIST, "list.svg");
icon_const!(PAUSE_RING, "pause-ring.svg");
icon_const!(PLAY_RING, "play-ring.svg");
icon_const!(PLAY_FILL, "play-fill.svg");
icon_const!(PAUSE_FILL, "pause-fill.svg");
icon_const!(ZAP, "zap-fill.svg");
icon_const!(KEBAB, "kebab-fill.svg");

/// An icon element tinted with `color`, sized in pixels.
pub fn icon(data: &'static [u8], size: f32, color: Hsla) -> Svg {
    svg()
        .data(data)
        .flex_shrink_0()
        .text_color(color)
        .w(px(size))
        .h(px(size))
}

/// Full-colour Chroma logo. GPUI's `svg()` element paints every path
/// with the text colour, so the multi-colour brand mark goes through
/// the image element (resvg) which preserves the SVG fills.
pub fn logo_img(size: f32) -> impl gpui::IntoElement {
    use std::sync::Arc;
    gpui::img(gpui::ImageSource::Image(Arc::new(gpui::Image {
        format: gpui::ImageFormat::Svg,
        bytes: LOGO_COLOR.to_vec(),
        id: 0x4348524f4d41,
    })))
    .flex_shrink_0()
    .w(px(size))
    .h(px(size))
}

/// Icon inside a fixed-size box (handy for alignment in rows).
pub fn icon_box(data: &'static [u8], size: f32, color: Hsla) -> impl IntoElement {
    gpui::div()
        .flex_shrink_0()
        .w(px(size))
        .h(px(size))
        .child(icon(data, size, color))
}
