use bevy::prelude::*;
use serde::Deserialize;

/// The icons in `fonts/Icons.ttf`: Lucide's, by Lucide's names, and the browser's own Portals and filled bookmark.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub enum IconName {
    ArrowBigUp,
    ArrowRight,
    ArrowUp,
    Bookmark,
    BookmarkFilled,
    Check,
    ChevronDown,
    ChevronLeft,
    ChevronRight,
    Clipboard,
    Clock,
    Copy,
    CornerDownLeft,
    Delete,
    Ghost,
    House,
    Keyboard,
    LayoutGrid,
    Locate,
    Maximize,
    Maximize2,
    Menu,
    MessageSquare,
    Minimize,
    Minimize2,
    Minus,
    Monitor,
    Navigation,
    Plus,
    Portal,
    PortalFar,
    Power,
    RectangleGoggles,
    RotateCw,
    Settings2,
    Square,
    SquareChevronDown,
    SquareChevronUp,
    Trash2,
    TriangleAlert,
    X,
}

impl IconName {
    pub fn glyph(self) -> char {
        match self {
            IconName::ArrowBigUp => '\u{e1e4}',
            IconName::ArrowRight => '\u{e049}',
            IconName::ArrowUp => '\u{e04a}',
            IconName::Bookmark => '\u{e060}',
            IconName::BookmarkFilled => '\u{f0002}',
            IconName::Check => '\u{e06c}',
            IconName::ChevronDown => '\u{e06d}',
            IconName::ChevronLeft => '\u{e06e}',
            IconName::ChevronRight => '\u{e06f}',
            IconName::Clipboard => '\u{e085}',
            IconName::Clock => '\u{e087}',
            IconName::Copy => '\u{e09e}',
            IconName::CornerDownLeft => '\u{e0a1}',
            IconName::Delete => '\u{e0ae}',
            IconName::Ghost => '\u{e20e}',
            IconName::House => '\u{e0f5}',
            IconName::Keyboard => '\u{e284}',
            IconName::LayoutGrid => '\u{e0ff}',
            IconName::Locate => '\u{e1da}',
            IconName::Maximize => '\u{e112}',
            IconName::Maximize2 => '\u{e113}',
            IconName::Menu => '\u{e115}',
            IconName::MessageSquare => '\u{e117}',
            IconName::Minimize => '\u{e11a}',
            IconName::Minimize2 => '\u{e11b}',
            IconName::Minus => '\u{e11c}',
            IconName::Monitor => '\u{e11d}',
            IconName::Navigation => '\u{e123}',
            IconName::Plus => '\u{e13d}',
            IconName::Portal => '\u{f0001}',
            IconName::PortalFar => '\u{f0003}',
            IconName::Power => '\u{e140}',
            IconName::RectangleGoggles => '\u{e656}',
            IconName::RotateCw => '\u{e149}',
            IconName::Settings2 => '\u{e245}',
            IconName::Square => '\u{e167}',
            IconName::SquareChevronDown => '\u{e3cf}',
            IconName::SquareChevronUp => '\u{e3d2}',
            IconName::Trash2 => '\u{e18e}',
            IconName::TriangleAlert => '\u{e193}',
            IconName::X => '\u{e1b2}',
        }
    }
}

/// The family name inside `Icons.ttf`.
pub const FAMILY: &str = "PlacefinderIcons";

/// Keeps the icon font loaded.
#[derive(Resource)]
struct IconFont(#[expect(dead_code)] Handle<Font>);

pub(crate) fn load(fonts: Option<ResMut<Assets<Font>>>, mut commands: Commands) {
    // Apps without text, as in tests, have no fonts.
    if let Some(mut fonts) = fonts {
        let font = Font::from_bytes(include_bytes!("../fonts/Icons.ttf").to_vec());
        commands.insert_resource(IconFont(fonts.add(font)));
    }
}
