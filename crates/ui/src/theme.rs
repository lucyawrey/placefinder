use crate::element::{Color, Space, TextSize};

/// What a UI's named colors and sizes mean, and how its controls look where an element doesn't say.
/// The default is the look Places get.
#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub background: [u8; 3],
    pub surface: [u8; 3],
    pub raised: [u8; 3],
    pub line: [u8; 3],
    pub foreground: [u8; 3],
    pub muted: [u8; 3],
    pub accent: [u8; 3],
    pub danger: [u8; 3],
    /// `Xxs` to `Xxl`, in pixels.
    pub spaces: [f32; 7],
    /// `S` to `Xl`, in pixels.
    pub text_sizes: [f32; 4],
    /// A button's text on its accent fill. `None` inherits it, as other text does.
    pub button_text: Option<Color>,
    /// The corners of buttons, text inputs, selects and sliders.
    pub control_radius: Space,
    /// The corners of a select's open list.
    pub list_radius: Space,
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
            spaces: [2.0, 4.0, 8.0, 12.0, 16.0, 24.0, 32.0],
            text_sizes: [13.0, 16.0, 22.0, 32.0],
            button_text: None,
            control_radius: Space::Px(0.0),
            list_radius: Space::Xs,
        }
    }
}

impl Theme {
    pub fn color(&self, color: Color) -> bevy::color::Color {
        let [r, g, b] = match color {
            Color::Background => self.background,
            Color::Surface => self.surface,
            Color::Raised => self.raised,
            Color::Line => self.line,
            Color::Foreground => self.foreground,
            Color::Muted => self.muted,
            Color::Accent => self.accent,
            Color::Danger => self.danger,
            Color::Clear => return bevy::color::Color::NONE,
            Color::Rgb(r, g, b) => [r, g, b],
        };
        bevy::color::Color::srgb_u8(r, g, b)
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
