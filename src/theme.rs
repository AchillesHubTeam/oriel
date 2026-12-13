//! Chroma chrome theme. Colours follow the original Chroma design tokens:
//! light ground #FFFFFF, ink #171717, frame #F4F4F4; dark ground #1C1C1C.

use gpui::{Hsla, Window, hsla, rgb};

#[derive(Clone, Debug)]
pub struct Theme {
    pub dark: bool,
    /// Window ground behind the page.
    pub ground: u32,
    /// Sidebar / panel surface.
    pub surface: u32,
    /// Raised surface (menus, popovers).
    pub raised: u32,
    /// Hover wash.
    pub hover: u32,
    /// Pressed / active wash.
    pub pressed: u32,
    /// Main ink.
    pub ink: u32,
    /// Secondary ink.
    pub ink_dim: u32,
    /// Tertiary ink (placeholders, hints).
    pub ink_faint: u32,
    /// Hairline borders.
    pub line: u32,
    /// Stronger borders.
    pub line_strong: u32,
    pub accent: u32,
    pub danger: u32,
    pub ok: u32,
    pub warn: u32,
    /// Selection wash inside text fields (ARGB with alpha in top byte).
    pub selection: u32,
    /// Page backdrop while a tab paints.
    pub page_bg: u32,
}

impl Theme {
    pub fn light() -> Self {
        Theme {
            dark: false,
            ground: 0xffffff,
            surface: 0xf5f5f6,
            raised: 0xffffff,
            hover: 0xebebee,
            pressed: 0xdedee3,
            ink: 0x17171b,
            ink_dim: 0x5f5f68,
            ink_faint: 0x9b9ba4,
            line: 0xe3e3e8,
            line_strong: 0xc9c9d1,
            accent: 0x6c5ce7,
            danger: 0xd93025,
            ok: 0x188038,
            warn: 0xb06000,
            selection: 0x6c5ce740,
            page_bg: 0xffffff,
        }
    }

    pub fn dark_theme() -> Self {
        Theme {
            dark: true,
            ground: 0x19191b,
            surface: 0x202023,
            raised: 0x2b2b2f,
            hover: 0x27272b,
            pressed: 0x333338,
            ink: 0xf4f4f5,
            ink_dim: 0xa8a8b0,
            ink_faint: 0x74747e,
            line: 0x2e2e33,
            line_strong: 0x45454e,
            accent: 0x8b7cff,
            danger: 0xff6a5e,
            ok: 0x4cc38a,
            warn: 0xffb224,
            selection: 0x8b7cff55,
            page_bg: 0x19191b,
        }
    }

    pub fn for_look(look: oriel_model::Look, window: &Window) -> Self {
        match look {
            oriel_model::Look::Light => Self::light(),
            oriel_model::Look::Dark => Self::dark_theme(),
            oriel_model::Look::System => {
                if matches!(
                    window.appearance(),
                    gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
                ) {
                    Self::dark_theme()
                } else {
                    Self::light()
                }
            }
        }
    }

    pub fn ink_h(&self) -> Hsla {
        rgb(self.ink).into()
    }
    pub fn dim_h(&self) -> Hsla {
        rgb(self.ink_dim).into()
    }
    pub fn faint_h(&self) -> Hsla {
        rgb(self.ink_faint).into()
    }
    pub fn accent_h(&self) -> Hsla {
        rgb(self.accent).into()
    }
    pub fn danger_h(&self) -> Hsla {
        rgb(self.danger).into()
    }
    pub fn ok_h(&self) -> Hsla {
        rgb(self.ok).into()
    }

    /// Alpha-tinted wash for selection/active states.
    pub fn wash(&self, alpha: f32) -> Hsla {
        let c = rgb(self.ink);
        hsla(c.r.into(), c.g.into(), c.b.into(), alpha)
    }

    pub fn space_colour(&self, idx: u8) -> u32 {
        oriel_model::SPACE_COLOURS
            .get(idx as usize)
            .copied()
            .unwrap_or(self.accent)
    }

    pub fn field_theme(&self) -> crate::text_input::TextFieldTheme {
        use crate::text_input::TextFieldTheme;
        if self.dark {
            TextFieldTheme {
                bg_idle: self.ground,
                bg_focused: self.raised,
                bg_hover: self.raised,
                border_idle: self.line,
                border_hover: self.line_strong,
                border_focus: self.accent,
                focus_ring: hsla(0.65, 0.6, 0.65, 0.22),
                text_color: rgb(self.ink).into(),
                placeholder_color: rgb(self.ink_faint).into(),
                selection_bg: self.selection,
                caret_color: rgb(self.accent).into(),
                bare: false,
            }
        } else {
            TextFieldTheme {
                bg_idle: self.hover,
                bg_focused: 0xffffff,
                bg_hover: 0xffffff,
                border_idle: self.line_strong,
                border_hover: self.ink_dim,
                border_focus: self.accent,
                focus_ring: hsla(0.65, 0.6, 0.6, 0.22),
                text_color: rgb(self.ink).into(),
                placeholder_color: rgb(self.ink_faint).into(),
                selection_bg: self.selection,
                caret_color: rgb(self.accent).into(),
                bare: false,
            }
        }
    }
}
