use std::fmt;

use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer};

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Box,
    Text,
    Span,
    Break,
    Button,
    Link,
    TextInput,
    Image,
    Toggle,
    Select,
    Item,
    Slider,
}

/// One element's fields, as `ui.check` declares them. Fields an element's kind doesn't
/// declare stay at their defaults. A `None` style field takes its default, or for `color` and
/// `font_size` the nearest ancestor's.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Element {
    #[serde(skip)]
    pub kind: Kind,
    /// A name for finding the element from code, unique within its file.
    pub id: String,
    pub text: String,
    /// Where a `Link` leads: any target a Portal takes.
    pub target: String,
    /// An `Image`'s file, relative to the Place.
    pub src: String,
    /// Text for a `TextInput`, `Select` and `Item`; a number for a `Slider`.
    pub value: Value,
    pub checked: bool,
    pub min: f32,
    pub max: f32,
    /// What a `Slider`'s value snaps to; 0 for none.
    pub step: f32,
    pub disabled: bool,
    pub select_all_on_focus: bool,
    pub heading: Option<Heading>,
    pub pressable: bool,
    pub focusable: bool,
    pub scroll: Option<Scroll>,
    pub position: Option<Position>,
    pub top: Option<Length>,
    pub left: Option<Length>,
    pub right: Option<Length>,
    pub bottom: Option<Length>,
    pub direction: Option<Direction>,
    pub gap: Option<Space>,
    pub padding: Option<Space>,
    pub margin: Option<Space>,
    pub width: Option<Length>,
    pub height: Option<Length>,
    pub align: Option<Align>,
    pub justify: Option<Justify>,
    pub background: Option<Color>,
    pub color: Option<Color>,
    pub font_size: Option<TextSize>,
    pub border: Option<Space>,
    pub border_color: Option<Color>,
    pub radius: Option<Space>,
}

impl Element {
    pub fn new(kind: Kind) -> Element {
        Element {
            kind,
            max: 1.0,
            ..Element::default()
        }
    }

    /// Its own `font_size`, else its heading level's.
    pub fn own_font_size(&self) -> Option<TextSize> {
        self.font_size.or(self.heading.map(|heading| match heading {
            Heading::H1 => TextSize::Xl,
            Heading::H2 => TextSize::L,
            _ => TextSize::M,
        }))
    }

    /// The words it adds to its `Text`: a line break for a `Break`.
    pub fn words(&self) -> &str {
        match self.kind {
            Kind::Break => "\n",
            _ => &self.text,
        }
    }

    pub fn pressable(&self) -> bool {
        self.pressable || matches!(self.kind, Kind::Button | Kind::Link)
    }

    pub fn focusable(&self) -> bool {
        let control = matches!(
            self.kind,
            Kind::Button
                | Kind::Link
                | Kind::TextInput
                | Kind::Toggle
                | Kind::Select
                | Kind::Item
                | Kind::Slider
        );
        (self.focusable || control) && !self.disabled
    }
}

/// A control's value, and what a `Change` event carries.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Text(String),
    Number(f32),
    Bool(bool),
}

impl Default for Value {
    fn default() -> Value {
        Value::Text(String::new())
    }
}

impl Value {
    /// The text, or "" for a number or a bool.
    pub fn text(&self) -> &str {
        match self {
            Value::Text(text) => text,
            _ => "",
        }
    }

    /// The number, or 0 for text or a bool.
    pub fn number(&self) -> f32 {
        match self {
            Value::Number(n) => *n,
            _ => 0.0,
        }
    }
}

/// `ui.check` says which kinds take text and which a number, so either reads here.
impl<'de> Deserialize<'de> for Value {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Value, D::Error> {
        struct ValueVisitor;

        impl Visitor<'_> for ValueVisitor {
            type Value = Value;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("text or a number")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Value, E> {
                Ok(Value::Text(v.into()))
            }

            fn visit_f64<E: de::Error>(self, v: f64) -> Result<Value, E> {
                Ok(Value::Number(v as f32))
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Value, E> {
                Ok(Value::Number(v as f32))
            }
        }

        deserializer.deserialize_any(ValueVisitor)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub enum Scroll {
    Vertical,
    Horizontal,
    Both,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub enum Position {
    Relative,
    Absolute,
}

// Token values are placeholders until the maintainer picks them.

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub enum Space {
    Xs,
    S,
    M,
    L,
    Xl,
    Px(f32),
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub enum Heading {
    H1,
    H2,
    H3,
    H4,
    H5,
    H6,
}

impl Space {
    pub fn px(self) -> f32 {
        match self {
            Space::Xs => 2.0,
            Space::S => 4.0,
            Space::M => 8.0,
            Space::L => 16.0,
            Space::Xl => 32.0,
            Space::Px(px) => px,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub enum TextSize {
    S,
    M,
    L,
    Xl,
    Px(f32),
}

impl TextSize {
    pub fn px(self) -> f32 {
        match self {
            TextSize::S => 13.0,
            TextSize::M => 16.0,
            TextSize::L => 22.0,
            TextSize::Xl => 32.0,
            TextSize::Px(px) => px,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub enum Color {
    Background,
    Surface,
    Foreground,
    Muted,
    Accent,
    Clear,
    Rgb(u8, u8, u8),
}

impl Color {
    /// sRGB channels from 0 to 1, and alpha.
    pub fn rgba(self) -> [f32; 4] {
        let rgb = |r: u8, g: u8, b: u8| [r, g, b, 255].map(|c| c as f32 / 255.0);
        match self {
            Color::Background => rgb(24, 24, 28),
            Color::Surface => rgb(44, 44, 52),
            Color::Foreground => rgb(230, 230, 236),
            Color::Muted => rgb(150, 150, 160),
            Color::Accent => rgb(90, 140, 240),
            Color::Clear => [0.0; 4],
            Color::Rgb(r, g, b) => rgb(r, g, b),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub enum Length {
    Auto,
    Fill,
    Px(f32),
    Percent(f32),
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub enum Direction {
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub enum Align {
    Start,
    Center,
    End,
    Stretch,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub enum Justify {
    Start,
    Center,
    End,
    Between,
}
