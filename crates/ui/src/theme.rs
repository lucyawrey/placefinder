use std::collections::HashMap;

use bevy::color::Color as Shown;
use bevy::text::FontSource;
use check_core::modules::MemFiles;
use serde::Deserialize;

use crate::element::{Color, Font, Space, TextSize};
use crate::read::ReadError;

const CLASS: &str = include_str!("theme.check");

/// What a UI's named colors and sizes mean, and how its controls look where an element doesn't say.
/// The default is the look Places get.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Theme {
    pub background: [u8; 3],
    pub surface: [u8; 3],
    pub raised: [u8; 3],
    pub line: [u8; 3],
    pub foreground: [u8; 3],
    pub muted: [u8; 3],
    pub accent: [u8; 3],
    pub danger: [u8; 3],
    /// Behind selected text.
    pub selection: [u8; 3],
    /// `Xxs` to `Xxl`, in pixels.
    pub spaces: [f32; 7],
    /// `S` to `Xl`, in pixels.
    pub text_sizes: [f32; 4],
    /// A button's text on its accent fill. `None` inherits it, as other text does.
    pub button_text: Option<[u8; 3]>,
    /// The corners of buttons, text inputs, selects and sliders, in pixels.
    pub control_radius: f32,
    /// The corners of a select's open list, in pixels.
    pub list_radius: f32,
    /// Draws toggles as switches, and sliders as a thin line with a round handle.
    pub rounded: bool,
    /// Family names of loaded fonts. Empty for Bevy's own font.
    pub heading_font: String,
    pub text_font: String,
    pub mono_font: String,
}

impl Default for Theme {
    fn default() -> Theme {
        Theme {
            background: [24, 24, 28],
            surface: [44, 44, 52],
            raised: [62, 62, 72],
            line: [84, 84, 96],
            foreground: [230, 230, 236],
            muted: [150, 150, 160],
            accent: [90, 140, 240],
            danger: [240, 100, 100],
            selection: [90, 140, 240],
            spaces: [2.0, 4.0, 8.0, 12.0, 16.0, 24.0, 32.0],
            text_sizes: [13.0, 16.0, 22.0, 32.0],
            button_text: None,
            control_radius: 0.0,
            list_radius: 4.0,
            rounded: false,
            heading_font: String::new(),
            text_font: String::new(),
            mono_font: String::new(),
        }
    }
}

impl Theme {
    /// Reads a `.con` file, checked against `theme.check`.
    pub fn read(path: &str, text: &str) -> Result<Theme, ReadError> {
        let files = MemFiles(HashMap::from([("theme/theme.check".into(), CLASS.into())]));
        let (theme, _) =
            check_serde::from_str_with_class(&files, "theme/", "theme", path, text, "theme.Theme")
                .map_err(|e| ReadError::Invalid(e.to_string()))?;
        Ok(theme)
    }

    pub fn color(&self, color: Color) -> Shown {
        let [r, g, b] = match color {
            Color::Background => self.background,
            Color::Surface => self.surface,
            Color::Raised => self.raised,
            Color::Line => self.line,
            Color::Foreground => self.foreground,
            Color::Muted => self.muted,
            Color::Accent => self.accent,
            Color::Danger => self.danger,
            Color::Clear => return Shown::NONE,
            Color::Rgb(r, g, b) => [r, g, b],
        };
        Shown::srgb_u8(r, g, b)
    }

    pub fn font(&self, font: Font) -> FontSource {
        let family = match font {
            Font::Heading => &self.heading_font,
            Font::Text => &self.text_font,
            Font::Mono => &self.mono_font,
        };
        if family.is_empty() {
            FontSource::default()
        } else {
            FontSource::family(family.as_str())
        }
    }

    /// In pixels.
    pub fn space(&self, space: Space) -> f32 {
        let [xxs, xs, s, m, l, xl, xxl] = self.spaces;
        match space {
            Space::Xxs => xxs,
            Space::Xs => xs,
            Space::S => s,
            Space::M => m,
            Space::L => l,
            Space::Xl => xl,
            Space::Xxl => xxl,
            Space::Px(px) => px,
        }
    }

    /// In pixels.
    pub fn text_size(&self, size: TextSize) -> f32 {
        let [s, m, l, xl] = self.text_sizes;
        match size {
            TextSize::S => s,
            TextSize::M => m,
            TextSize::L => l,
            TextSize::Xl => xl,
            TextSize::Px(px) => px,
        }
    }
}
