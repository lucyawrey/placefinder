use std::fmt;

use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::text::EditableText;
use bevy_mod_xr::session::{XrState, session_running};

use crate::added_portals::OpenPortal;
use crate::places::{Status, Travel};
use crate::settings::{EnterOpens, Home, Immersive, Saving};
use crate::sheets::{OpenSheet, Sheet};

/// A key, pressed while holding exactly these modifiers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Keybind {
    pub key: KeyCode,
    ctrl: bool,
    alt: bool,
    shift: bool,
    /// Cmd on macOS, and the Windows key elsewhere.
    command: bool,
}

const MAC: bool = cfg!(target_os = "macos");

/// The keys that can be bound, besides letters, digits and F1 to F12, by the names
/// `settings.con` uses.
const NAMED: [(KeyCode, &str); 26] = [
    (KeyCode::Comma, ","),
    (KeyCode::Period, "."),
    (KeyCode::Slash, "/"),
    (KeyCode::Semicolon, ";"),
    (KeyCode::Quote, "'"),
    (KeyCode::BracketLeft, "["),
    (KeyCode::BracketRight, "]"),
    (KeyCode::Backslash, "\\"),
    (KeyCode::Backquote, "`"),
    (KeyCode::Minus, "-"),
    (KeyCode::Equal, "="),
    (KeyCode::Space, "Space"),
    (KeyCode::Enter, "Enter"),
    (KeyCode::Tab, "Tab"),
    (KeyCode::Backspace, "Backspace"),
    (KeyCode::Delete, "Delete"),
    (KeyCode::Insert, "Insert"),
    (KeyCode::Home, "Home"),
    (KeyCode::End, "End"),
    (KeyCode::PageUp, "PageUp"),
    (KeyCode::PageDown, "PageDown"),
    (KeyCode::ArrowUp, "Up"),
    (KeyCode::ArrowDown, "Down"),
    (KeyCode::ArrowLeft, "Left"),
    (KeyCode::ArrowRight, "Right"),
    (KeyCode::Escape, "Escape"),
];

fn name(key: KeyCode) -> Option<String> {
    if let Some((_, name)) = NAMED.iter().find(|(named, _)| *named == key) {
        return Some((*name).into());
    }
    let code = format!("{key:?}");
    let short = code
        .strip_prefix("Key")
        .or_else(|| code.strip_prefix("Digit"))
        .unwrap_or(&code);
    let function = code
        .strip_prefix('F')
        .and_then(|n| n.parse().ok())
        .is_some_and(|n: u8| n <= 12);
    (short.len() == 1 || function).then(|| short.into())
}

fn key(name_wanted: &str) -> Option<KeyCode> {
    use KeyCode::*;
    let plain = [
        KeyA, KeyB, KeyC, KeyD, KeyE, KeyF, KeyG, KeyH, KeyI, KeyJ, KeyK, KeyL, KeyM, KeyN, KeyO,
        KeyP, KeyQ, KeyR, KeyS, KeyT, KeyU, KeyV, KeyW, KeyX, KeyY, KeyZ, Digit0, Digit1, Digit2,
        Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9, F1, F2, F3, F4, F5, F6, F7, F8, F9,
        F10, F11, F12,
    ];
    plain
        .into_iter()
        .chain(NAMED.map(|(key, _)| key))
        .find(|key| name(*key).is_some_and(|name| name.eq_ignore_ascii_case(name_wanted)))
}

impl Keybind {
    const fn plain(key: KeyCode) -> Keybind {
        Keybind {
            key,
            ctrl: false,
            alt: false,
            shift: false,
            command: false,
        }
    }

    /// `key` with the modifiers held now.
    pub fn held(key: KeyCode, keys: &ButtonInput<KeyCode>) -> Keybind {
        Keybind {
            key,
            ctrl: keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]),
            alt: keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]),
            shift: keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]),
            command: keys.any_pressed([KeyCode::SuperLeft, KeyCode::SuperRight]),
        }
    }

    pub fn just_pressed(self, keys: &ButtonInput<KeyCode>) -> bool {
        keys.just_pressed(self.key) && Keybind::held(self.key, keys) == self
    }

    /// Whether pressing it while typing would type or move the caret.
    pub fn types(self) -> bool {
        !(self.ctrl || self.alt || self.command)
    }

    /// Whether it can be bound: it has a name, and isn't what walking, jumping, moving between
    /// controls, fullscreen or Escape use.
    pub fn allowed(self) -> bool {
        use KeyCode::*;
        let taken = [KeyW, KeyA, KeyS, KeyD, Space, Enter, Tab];
        name(self.key).is_some()
            && self.key != Escape
            && !(self.types() && self.key == F11 && !MAC)
            && !(self.types() && taken.contains(&self.key))
    }

    /// Reads one as `settings.con` has it, such as `Ctrl+Shift+H`.
    pub fn read(text: &str) -> Option<Keybind> {
        let mut parts = text.split('+').map(str::trim);
        let mut bind = Keybind::plain(key(parts.next_back()?)?);
        for modifier in parts {
            let held = match modifier.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => &mut bind.ctrl,
                "alt" | "option" => &mut bind.alt,
                "shift" => &mut bind.shift,
                "cmd" | "command" | "super" | "win" => &mut bind.command,
                _ => return None,
            };
            *held = true;
        }
        Some(bind).filter(|bind| bind.allowed())
    }
}

impl fmt::Display for Keybind {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let command = match () {
            _ if MAC => "Cmd",
            _ if cfg!(windows) => "Win",
            _ => "Super",
        };
        for (held, modifier) in [
            (self.ctrl, "Ctrl"),
            (self.alt, if MAC { "Option" } else { "Alt" }),
            (self.shift, "Shift"),
            (self.command, command),
        ] {
            if held {
                write!(f, "{modifier}+")?;
            }
        }
        f.write_str(&name(self.key).unwrap_or_default())
    }
}

pub fn is_modifier(key: KeyCode) -> bool {
    use KeyCode::*;
    matches!(
        key,
        ControlLeft
            | ControlRight
            | AltLeft
            | AltRight
            | ShiftLeft
            | ShiftRight
            | SuperLeft
            | SuperRight
    )
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Settings,
    Home,
    Immersive,
    Fly,
    Noclip,
}

impl Action {
    pub const ALL: [Action; 5] = [
        Action::Settings,
        Action::Home,
        Action::Immersive,
        Action::Fly,
        Action::Noclip,
    ];

    /// Its field in `settings.con`.
    pub fn field(self) -> &'static str {
        match self {
            Action::Settings => "settings_key",
            Action::Home => "home_key",
            Action::Immersive => "immersive_key",
            Action::Fly => "fly_key",
            Action::Noclip => "noclip_key",
        }
    }
}

/// What's pressed for each action, in the order of `Action::ALL`.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct Keybinds([Keybind; 5]);

impl Default for Keybinds {
    fn default() -> Self {
        let command = |key| Keybind {
            ctrl: !MAC,
            command: MAC,
            ..Keybind::plain(key)
        };
        let home = match MAC {
            // Mac keyboards have no Home key.
            true => Keybind {
                shift: true,
                ..command(KeyCode::KeyH)
            },
            false => Keybind {
                alt: true,
                ..Keybind::plain(KeyCode::Home)
            },
        };
        Keybinds([
            command(KeyCode::Comma),
            home,
            Keybind {
                shift: true,
                ..command(KeyCode::KeyF)
            },
            Keybind::plain(KeyCode::KeyF),
            Keybind::plain(KeyCode::KeyV),
        ])
    }
}

impl Keybinds {
    pub fn get(&self, action: Action) -> Keybind {
        self.0[action as usize]
    }

    /// The defaults with `set` in place of some, except one that can't be used or that another
    /// action has.
    pub fn with(set: [Option<Keybind>; 5]) -> Self {
        let defaults = Self::default();
        let mut binds = defaults;
        for (bind, set) in binds.0.iter_mut().zip(set) {
            *bind = set.filter(|set| set.allowed()).unwrap_or(*bind);
        }
        // Going back to a default can take a key from another action, so look at all of them again.
        while let Some(action) = Action::ALL.into_iter().rev().find(|&action| {
            let bind = binds.get(action);
            bind != defaults.get(action) && binds.used(action, bind)
        }) {
            binds.0[action as usize] = defaults.get(action);
        }
        binds
    }

    /// Whether an action other than `action` has `bind`.
    fn used(&self, action: Action, bind: Keybind) -> bool {
        (Action::ALL.iter()).any(|&a| a != action && self.get(a) == bind)
    }

    /// Binds it, unless it can't be used or another action has it.
    pub fn set(&mut self, action: Action, bind: Keybind) -> bool {
        let free = bind.allowed() && !self.used(action, bind);
        if free {
            self.0[action as usize] = bind;
        }
        free
    }
}

/// Opens and closes settings, goes Home, and turns immersive mode on and off.
pub fn shortcuts(
    keys: Res<ButtonInput<KeyCode>>,
    binds: Res<Keybinds>,
    inputs: Query<(), With<EditableText>>,
    home: Res<Home>,
    enter: Res<EnterOpens>,
    status: Res<Status>,
    headset: Option<Res<XrState>>,
    mut immersive: ResMut<Immersive>,
    mut saving: ResMut<Saving>,
    mut focus: ResMut<InputFocus>,
    mut open: ResMut<OpenSheet>,
    mut travel: MessageWriter<Travel>,
    mut portal: MessageWriter<OpenPortal>,
) {
    let typing = focus.get().is_some_and(|f| inputs.contains(f));
    let pressed = |action| {
        let bind = binds.get(action);
        bind.just_pressed(&keys) && !(typing && bind.types())
    };
    if pressed(Action::Settings) {
        open.toggle(Sheet::Settings);
        focus.clear();
    }
    if pressed(Action::Home) {
        match enter.opens_home(&status) {
            true => _ = portal.write(OpenPortal(home.0.clone())),
            false => _ = travel.write(Travel::to(&home.0)),
        }
        focus.clear();
    }
    if pressed(Action::Immersive) && !session_running(headset) {
        let on = !immersive.0;
        immersive.turn(on, &mut saving);
        focus.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keybinds_read_back_as_theyre_written() {
        for text in [
            "F",
            "F5",
            "7",
            "Ctrl+,",
            "Ctrl+Shift+H",
            "Shift+Up",
            "Ctrl+W",
        ] {
            assert_eq!(Keybind::read(text).unwrap().to_string(), text);
        }
        assert_eq!(Keybind::read("ctrl + g"), Keybind::read("Ctrl+G"));
        for bad in [
            "",
            "W",
            "Space",
            "FF",
            "Ctrl",
            "Ctrl+",
            "Ctrl+Escape",
            "Hyper+G",
        ] {
            assert_eq!(Keybind::read(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_keybind_needs_exactly_its_modifiers() {
        let mut keys = ButtonInput::default();
        keys.press(KeyCode::ControlRight);
        keys.press(KeyCode::KeyG);
        assert!(Keybind::read("Ctrl+G").unwrap().just_pressed(&keys));
        for other in ["G", "Ctrl+Shift+G", "Alt+G"] {
            assert!(
                !Keybind::read(other).unwrap().just_pressed(&keys),
                "{other}"
            );
        }
    }
}
