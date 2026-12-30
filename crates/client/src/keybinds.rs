use std::fmt;

use bevy::ecs::system::SystemParam;
use bevy::input_focus::{FocusCause, InputFocus};
use bevy::prelude::*;
use bevy::text::EditableText;
use bevy_mod_xr::session::{XrState, session_running};
use ui::{Drawn, Event, EventKind, UiRoot};

use crate::added_portals::OpenPortal;
use crate::frame::Fullscreen;
use crate::menu::{Menu, MenuOpen};
use crate::nav::find;
use crate::places::{Status, Travel};
use crate::settings::{EnterOpens, Home, Immersive, Saving};
use crate::sheets::{OpenSheet, Sheet};
use crate::top_bar::TopBar;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    Key(KeyCode),
    Mouse(MouseButton),
}

impl Input {
    pub fn just_pressed(
        self,
        keys: &ButtonInput<KeyCode>,
        mouse: &ButtonInput<MouseButton>,
    ) -> bool {
        match self {
            Input::Key(key) => keys.just_pressed(key),
            Input::Mouse(button) => mouse.just_pressed(button),
        }
    }
}

/// The key or mouse button pressed this frame that could be bound, if any.
pub fn just_pressed(
    keys: &ButtonInput<KeyCode>,
    mouse: &ButtonInput<MouseButton>,
) -> Option<Input> {
    let key = (keys.get_just_pressed()).find(|key| !is_modifier(**key));
    let button = MOUSE.map(|(button, _)| button);
    (key.map(|key| Input::Key(*key))).or_else(|| {
        (button.into_iter())
            .find(|button| mouse.just_pressed(*button))
            .map(Input::Mouse)
    })
}

/// A key or mouse button, pressed while holding exactly these modifiers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Keybind {
    pub input: Input,
    ctrl: bool,
    alt: bool,
    shift: bool,
    /// Cmd on macOS, and the Windows key elsewhere.
    command: bool,
}

const MAC: bool = cfg!(target_os = "macos");

/// The keys that can be bound, besides letters, digits and F1 to F12, by the names
/// `settings.con` uses.
const NAMED: [(KeyCode, &str); 41] = [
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
    (KeyCode::Numpad0, "Numpad0"),
    (KeyCode::Numpad1, "Numpad1"),
    (KeyCode::Numpad2, "Numpad2"),
    (KeyCode::Numpad3, "Numpad3"),
    (KeyCode::Numpad4, "Numpad4"),
    (KeyCode::Numpad5, "Numpad5"),
    (KeyCode::Numpad6, "Numpad6"),
    (KeyCode::Numpad7, "Numpad7"),
    (KeyCode::Numpad8, "Numpad8"),
    (KeyCode::Numpad9, "Numpad9"),
    (KeyCode::NumpadAdd, "NumpadPlus"),
    (KeyCode::NumpadSubtract, "NumpadMinus"),
    (KeyCode::NumpadMultiply, "NumpadMultiply"),
    (KeyCode::NumpadDivide, "NumpadDivide"),
    (KeyCode::NumpadDecimal, "NumpadDecimal"),
];

/// The mouse buttons that can be bound: the left and right ones press things.
const MOUSE: [(MouseButton, &str); 3] = [
    (MouseButton::Middle, "MouseMiddle"),
    (MouseButton::Back, "MouseBack"),
    (MouseButton::Forward, "MouseForward"),
];

fn input_name(input: Input) -> Option<String> {
    match input {
        Input::Key(key) => name(key),
        Input::Mouse(button) => (MOUSE.iter())
            .find(|(named, _)| *named == button)
            .map(|(_, name)| (*name).into()),
    }
}

fn input(name_wanted: &str) -> Option<Input> {
    let button = (MOUSE.iter()).find(|(_, name)| name.eq_ignore_ascii_case(name_wanted));
    button
        .map(|(button, _)| Input::Mouse(*button))
        .or_else(|| key(name_wanted).map(Input::Key))
}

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
    const fn plain(input: Input) -> Keybind {
        Keybind {
            input,
            ctrl: false,
            alt: false,
            shift: false,
            command: false,
        }
    }

    /// `input` with the modifiers held now.
    pub fn held(input: Input, keys: &ButtonInput<KeyCode>) -> Keybind {
        Keybind {
            input,
            ctrl: keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]),
            alt: keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]),
            shift: keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]),
            command: keys.any_pressed([KeyCode::SuperLeft, KeyCode::SuperRight]),
        }
    }

    /// Whether pressing it while typing would type or move the caret.
    fn types(self) -> bool {
        let Input::Key(key) = self.input else {
            return false;
        };
        let function = name(key).is_some_and(|name| name.len() > 1 && name.starts_with('F'));
        !(self.ctrl || self.alt || self.command || function)
    }

    /// It as `action` can have it: without modifiers for moving. `None` if it has no name, or is
    /// what presses and moves between controls or closes things.
    fn fit(self, action: Action) -> Option<Keybind> {
        use KeyCode::*;
        let bind = match action.moves() {
            true => Keybind::plain(self.input),
            false => self,
        };
        let kept = match bind.input {
            Input::Key(Escape) => true,
            Input::Key(Enter | Tab) => bind.types(),
            Input::Key(Space) => bind.types() && !action.moves(),
            _ => false,
        };
        (input_name(bind.input).is_some() && !kept).then_some(bind)
    }

    /// Reads one as `settings.con` has it, such as `Ctrl+Shift+H`.
    pub fn read(text: &str) -> Option<Keybind> {
        let mut parts = text.split('+').map(str::trim);
        let mut bind = Keybind::plain(input(parts.next_back()?)?);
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
        Some(bind)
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
        f.write_str(&input_name(self.input).unwrap_or_default())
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
    WalkForward,
    WalkBack,
    WalkLeft,
    WalkRight,
    Jump,
    FlyUp,
    FlyDown,
    Fly,
    Noclip,
    Back,
    Forward,
    Reload,
    Address,
    Home,
    Settings,
    Immersive,
    Fullscreen,
    Chat,
}

const ACTIONS: usize = Action::ALL.len();

impl Action {
    pub const ALL: [Action; 18] = [
        Action::WalkForward,
        Action::WalkBack,
        Action::WalkLeft,
        Action::WalkRight,
        Action::Jump,
        Action::FlyUp,
        Action::FlyDown,
        Action::Fly,
        Action::Noclip,
        Action::Back,
        Action::Forward,
        Action::Reload,
        Action::Address,
        Action::Home,
        Action::Settings,
        Action::Immersive,
        Action::Fullscreen,
        Action::Chat,
    ];

    /// Its field in `settings.con`.
    pub fn field(self) -> &'static str {
        match self {
            Action::WalkForward => "walk_forward_key",
            Action::WalkBack => "walk_back_key",
            Action::WalkLeft => "walk_left_key",
            Action::WalkRight => "walk_right_key",
            Action::Jump => "jump_key",
            Action::FlyUp => "fly_up_key",
            Action::FlyDown => "fly_down_key",
            Action::Fly => "fly_key",
            Action::Noclip => "noclip_key",
            Action::Back => "back_key",
            Action::Forward => "forward_key",
            Action::Reload => "reload_key",
            Action::Address => "address_key",
            Action::Home => "home_key",
            Action::Settings => "settings_key",
            Action::Immersive => "immersive_key",
            Action::Fullscreen => "fullscreen_key",
            Action::Chat => "chat_key",
        }
    }

    /// Whether it moves the player, whatever modifiers are held.
    fn moves(self) -> bool {
        use Action::*;
        matches!(
            self,
            WalkForward | WalkBack | WalkLeft | WalkRight | Jump | FlyUp | FlyDown
        )
    }

    /// Whether one key can do both, since they never happen at once.
    fn shares(self, other: Action) -> bool {
        use Action::*;
        matches!((self, other), (Jump, FlyUp) | (FlyUp, Jump))
    }

    /// What presses it unless it's changed.
    fn usual(self) -> Binds {
        let one = |text| [Keybind::read(text), None];
        let two = |text, other| [Keybind::read(text), Keybind::read(other)];
        match self {
            Action::WalkForward => one("W"),
            Action::WalkBack => one("S"),
            Action::WalkLeft => one("A"),
            Action::WalkRight => one("D"),
            Action::Jump | Action::FlyUp => one("Space"),
            Action::FlyDown => one("C"),
            Action::Fly => one("F"),
            Action::Noclip => one("V"),
            Action::Back => two(if MAC { "Cmd+[" } else { "Alt+Left" }, "MouseBack"),
            Action::Forward => two(if MAC { "Cmd+]" } else { "Alt+Right" }, "MouseForward"),
            Action::Reload => one(if MAC { "Cmd+R" } else { "Ctrl+R" }),
            Action::Address => one(if MAC { "Cmd+L" } else { "Ctrl+L" }),
            // Mac keyboards have no Home key.
            Action::Home => one(if MAC { "Cmd+Shift+H" } else { "Alt+Home" }),
            Action::Settings => one(if MAC { "Cmd+," } else { "Ctrl+," }),
            Action::Immersive => one(if MAC { "Cmd+Shift+F" } else { "Ctrl+Shift+F" }),
            Action::Fullscreen if MAC => [None; 2],
            Action::Fullscreen => one("F11"),
            Action::Chat if !cfg!(feature = "agent-chat") => [None; 2],
            Action::Chat => one(if MAC { "Cmd+Shift+A" } else { "Ctrl+Shift+A" }),
        }
    }
}

/// What presses an action. Only the second is `None`, or both.
pub type Binds = [Option<Keybind>; 2];

/// Reads what `settings.con` has for an action, such as `Alt+Left, MouseBack`.
pub fn read_binds(action: Action, text: &str) -> Option<Binds> {
    let mut parts = text
        .split(", ")
        .map(|part| Keybind::read(part)?.fit(action));
    let binds = [
        Some(parts.next()??),
        parts.next().map_or(Some(None), |b| b.map(Some))?,
    ];
    (parts.next().is_none() && binds[0] != binds[1]).then_some(binds)
}

/// In the order of `Action::ALL`.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct Keybinds([Binds; ACTIONS]);

impl Default for Keybinds {
    fn default() -> Self {
        Keybinds(Action::ALL.map(Action::usual))
    }
}

impl Keybinds {
    pub fn get(&self, action: Action) -> Binds {
        self.0[action as usize]
    }

    /// As `settings.con` has them.
    pub fn text(&self, action: Action) -> String {
        let binds = self.get(action).into_iter().flatten();
        binds.map(|b| b.to_string()).collect::<Vec<_>>().join(", ")
    }

    /// The defaults with `set` in place of some, except those another action has.
    pub fn with(set: [Option<Binds>; ACTIONS]) -> Self {
        let defaults = Self::default();
        let mut binds = defaults;
        for (bind, set) in binds.0.iter_mut().zip(set) {
            *bind = set.unwrap_or(*bind);
        }
        // Going back to a default can take a key from another action, so look at all of them again.
        while let Some(action) = Action::ALL.into_iter().rev().find(|&action| {
            let own = binds.get(action);
            own != defaults.get(action) && own.into_iter().flatten().any(|b| binds.used(action, b))
        }) {
            binds.0[action as usize] = defaults.get(action);
        }
        binds
    }

    /// Whether an action that can't share it with `action` has `bind`.
    fn used(&self, action: Action, bind: Keybind) -> bool {
        (Action::ALL.into_iter())
            .filter(|&other| other != action && !other.shares(action))
            .any(|other| self.get(other).contains(&Some(bind)))
    }

    /// Binds it as the action's first or second, unless it can't be used or is taken.
    pub fn set(&mut self, action: Action, which: usize, bind: Keybind) -> bool {
        let Some(bind) = bind.fit(action) else {
            return false;
        };
        let other = self.get(action)[1 - which];
        let free = other != Some(bind) && !self.used(action, bind);
        if free {
            self.0[action as usize][which] = Some(bind);
        }
        free
    }

    pub fn remove_second(&mut self, action: Action) {
        self.0[action as usize][1] = None;
    }
}

/// What's pressed now, by action.
#[derive(SystemParam)]
pub struct Pressed<'w> {
    keys: Res<'w, ButtonInput<KeyCode>>,
    mouse: Res<'w, ButtonInput<MouseButton>>,
    binds: Res<'w, Keybinds>,
}

impl Pressed<'_> {
    pub fn held(&self, action: Action) -> bool {
        (self.binds.get(action).into_iter().flatten()).any(|bind| match bind.input {
            Input::Key(key) => self.keys.pressed(key),
            Input::Mouse(button) => self.mouse.pressed(button),
        })
    }

    pub fn just(&self, action: Action) -> bool {
        self.just_with(action, |_| true)
    }

    fn just_with(&self, action: Action, counts: impl Fn(Keybind) -> bool) -> bool {
        (self.binds.get(action).into_iter().flatten()).any(|bind| {
            let exact = action.moves() || Keybind::held(bind.input, &self.keys) == bind;
            exact && bind.input.just_pressed(&self.keys, &self.mouse) && counts(bind)
        })
    }
}

/// Does what the keys that work anywhere ask for.
pub fn shortcuts(
    pressed: Pressed,
    inputs: Query<(), With<EditableText>>,
    home: Res<Home>,
    enter: Res<EnterOpens>,
    status: Res<Status>,
    headset: Option<Res<XrState>>,
    bar: Option<Single<(Entity, &UiRoot, &Drawn), With<TopBar>>>,
    menu: Option<Single<(&UiRoot, &Drawn), (With<Menu>, Without<TopBar>)>>,
    (mut menu_open, mut immersive): (ResMut<MenuOpen>, ResMut<Immersive>),
    mut saving: ResMut<Saving>,
    mut focus: ResMut<InputFocus>,
    mut open: ResMut<OpenSheet>,
    mut travel: MessageWriter<Travel>,
    mut portal: MessageWriter<OpenPortal>,
    mut fullscreen: MessageWriter<Fullscreen>,
    mut events: MessageWriter<Event>,
) {
    let typing = focus.get().is_some_and(|f| inputs.contains(f));
    let in_headset = session_running(headset);
    let pressed = |action| pressed.just_with(action, |bind| !(typing && bind.types()));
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
    if pressed(Action::Fullscreen) {
        fullscreen.write(Fullscreen);
    }
    if let Some(bar) = &bar {
        let (root, ui, _) = **bar;
        for (action, button) in [
            (Action::Back, "back"),
            (Action::Forward, "forward"),
            (Action::Reload, "reload"),
            (Action::Chat, "chat"),
        ] {
            if pressed(action) {
                events.write(Event {
                    root,
                    element: find(&ui.tree, button),
                    kind: EventKind::Activate,
                });
            }
        }
    }
    if pressed(Action::Address) && !in_headset {
        let shown = match immersive.0 {
            true => menu.map(|menu| *menu),
            false => bar.map(|bar| (bar.1, bar.2)),
        };
        if let Some(address) = shown.and_then(|(ui, drawn)| drawn.entity(find(&ui.tree, "address")))
        {
            open.0 = None;
            menu_open.0 = immersive.0;
            focus.set(address, FocusCause::Navigated);
        }
    }
    if pressed(Action::Immersive) && !in_headset {
        let on = !immersive.0;
        immersive.turn(on, &mut saving);
        focus.clear();
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;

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
            "Space",
            "MouseBack",
            "=",
            "Ctrl+NumpadPlus",
        ] {
            assert_eq!(Keybind::read(text).unwrap().to_string(), text);
        }
        assert_eq!(Keybind::read("ctrl + g"), Keybind::read("Ctrl+G"));
        for bad in ["", "FF", "MouseLeft", "Ctrl", "Ctrl+", "Hyper+G"] {
            assert_eq!(Keybind::read(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_number_pads_keys_are_their_own() {
        for (pad, other) in [("NumpadPlus", "="), ("Numpad7", "7")] {
            let [pad, other] = [pad, other].map(|text| Keybind::read(text).unwrap());
            assert_ne!(pad, other);
            let mut binds = Keybinds::default();
            assert!(binds.set(Action::Fly, 0, other));
            assert!(binds.set(Action::Noclip, 0, pad));
        }
    }

    #[test]
    fn a_shortcut_needs_exactly_its_modifiers_and_moving_ignores_them() {
        let mut world = World::new();
        let mut keys = ButtonInput::default();
        for key in [KeyCode::ControlRight, KeyCode::KeyG, KeyCode::KeyW] {
            keys.press(key);
        }
        world.insert_resource(keys);
        world.init_resource::<ButtonInput<MouseButton>>();
        let mut fires = |text: &str| {
            let mut binds = Keybinds::default();
            assert!(binds.set(Action::Fly, 0, Keybind::read(text).unwrap()));
            world.insert_resource(binds);
            let check =
                |pressed: Pressed| [Action::Fly, Action::WalkForward].map(|a| pressed.just(a));
            world.run_system_once(check).unwrap()
        };
        assert_eq!(fires("Ctrl+G"), [true, true]);
        for other in ["G", "Ctrl+Shift+G", "Alt+G"] {
            assert_eq!(fires(other), [false, true], "{other}");
        }
    }

    #[test]
    fn only_jumping_and_flying_up_share_a_key() {
        let mut binds = Keybinds::default();
        for action in Action::ALL {
            for bind in binds.get(action).into_iter().flatten() {
                assert!(!binds.used(action, bind), "{action:?}");
            }
        }
        let e = Keybind::read("E").unwrap();
        assert!(binds.set(Action::Jump, 1, e));
        assert!(binds.set(Action::FlyUp, 1, e));
        assert!(!binds.set(Action::FlyDown, 1, e));
        assert!(!binds.set(Action::Jump, 0, e));
    }
}
