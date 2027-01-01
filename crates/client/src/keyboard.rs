use std::time::Duration;

use bevy::input::ButtonState;
use bevy::input::keyboard::{Key, KeyboardInput, NativeKey, NativeKeyCode};
use bevy::input_focus::{AcquireFocus, InputFocus};
use bevy::picking::events::PointerPress;
use bevy::picking::pointer::{PointerButton, PointerInput};
use bevy::prelude::*;
use bevy::text::EditableText;
use bevy::ui::Pressed;
use bevy::ui_widgets::ActivateOnPress;
use bevy::window::PrimaryWindow;
use ui::{
    Align, Color as Token, Direction, Drawn, Element, Event, EventKind, IconName, Id, Justify,
    Kind, Length, Space, TextSize, Tree, UiRoot,
};

use crate::nav::change;
use crate::panels::{LASERS, Panel, Surface, SurfaceSpawner};
use crate::theme::green_islands;
use crate::top_bar::Pieces;

// Where the keyboard opens and how large, for Lucy to tune by hand. Lengths are in meters and
// angles in degrees.
const WIDTH: f32 = 0.9;
/// From the eyes to its middle, unless the panel is nearer.
const DISTANCE: f32 = 1.0;
/// Between the panel's bottom edge and its top edge, as seen from the eyes.
const BELOW_PANEL: f32 = 1.0;
/// The furthest below level its middle goes, under a large panel.
const LOWEST: f32 = 45.0;
/// How far it leans back from facing the eyes, or forward if it's negative.
const TILT: f32 = 0.0;

/// The keys, a row each. The ones that aren't the character they type are in `icon` and `width`.
const LETTERS: [&str; 5] = [
    "1234567890⌫",
    "qwertyuiop⎘",
    " asdfghjkl⏎",
    "⇧zxcvbnm,./",
    "⇄←→␣:-⌄",
];
const SYMBOLS: [&str; 5] = [
    "1234567890⌫",
    "!@#$%^&*()⎘",
    " _+=[]{}|\\⏎",
    " `~;\"'<>?,./",
    "⇄←→␣:-⌄",
];

/// In logical pixels, with the gap after it.
const KEY: Vec2 = Vec2::new(80.0, 74.0);
const GAP: f32 = 6.0;
const EDGE: f32 = 14.0;
const SIZE: Vec2 = Vec2::new(
    11.5 * KEY.x - GAP + 2.0 * EDGE,
    5.0 * KEY.y - GAP + 2.0 * EDGE,
);
const SCALE: f32 = 1.5;

/// How long a key is held before it repeats, and then between repeats.
const REPEATS_AFTER: Duration = Duration::from_millis(500);
const REPEATS_EVERY: Duration = Duration::from_millis(60);

pub struct KeyboardPlugin;

impl Plugin for KeyboardPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<Buzz>()
            .add_observer(open)
            .add_observer(feel);
    }
}

/// Asks for a hand to feel that it pressed a key.
#[derive(Message)]
pub struct Buzz(pub usize);

#[derive(Clone, Copy, Default, PartialEq)]
enum Shift {
    #[default]
    Off,
    /// For one key.
    Once,
    On,
}

/// On the root the keyboard is drawn from.
#[derive(Component)]
pub struct Keyboard {
    /// The input a laser pressed.
    input: Option<Entity>,
    keys: Vec<(Id, char)>,
    /// The letters, then the symbols.
    pages: [Id; 2],
    symbols: bool,
    shift: Shift,
    /// What to do a frame after a key, once what it types into has seen it.
    after: Option<After>,
    /// The key that repeats, and when.
    repeats: Option<(Id, char, Duration)>,
}

#[derive(Clone, Copy, PartialEq)]
enum After {
    EndShift,
    Close,
}

fn width(key: char) -> f32 {
    match key {
        ' ' => 0.5,
        '⌫' | '⎘' | '⇧' | '⇄' | '⌄' => 1.5,
        '⏎' => 2.0,
        '␣' => 4.5,
        _ => 1.0,
    }
}

fn icon(key: char) -> Option<IconName> {
    Some(match key {
        '⌫' => IconName::Delete,
        '⎘' => IconName::Clipboard,
        '⏎' => IconName::CornerDownLeft,
        '⇧' => IconName::ArrowBigUp,
        '←' => IconName::ChevronLeft,
        '→' => IconName::ChevronRight,
        '⌄' => IconName::ChevronDown,
        _ => return None,
    })
}

fn add_page(tree: &mut Tree, rows: [&str; 5], turn: &str, keys: &mut Vec<(Id, char)>) -> Id {
    let gap = Some(Space::Px(GAP));
    let page = Element {
        gap,
        ..Element::new(Kind::Box)
    };
    let page = tree.append(tree.root(), page);
    for row in rows {
        let across = Element {
            gap,
            direction: Some(Direction::Horizontal),
            ..Element::new(Kind::Box)
        };
        let across = tree.append(page, across);
        for key in row.chars() {
            let space = Element {
                width: Some(Length::Px(width(key) * KEY.x - GAP)),
                height: Some(Length::Px(KEY.y - GAP)),
                ..Element::new(Kind::Box)
            };
            if key == ' ' {
                tree.append(across, space);
                continue;
            }
            let id = tree.append(
                across,
                Element {
                    pressable: true,
                    background: Some(Token::Raised),
                    radius: Some(Space::Px(16.0)),
                    align: Some(Align::Center),
                    justify: Some(Justify::Center),
                    ..space
                },
            );
            keys.push((id, key));
            let label = match icon(key) {
                Some(icon) => Element {
                    icon: Some(icon),
                    font_size: Some(TextSize::Px(26.0)),
                    ..Element::new(Kind::Icon)
                },
                None => Element {
                    text: match key {
                        '⇄' => turn.into(),
                        '␣' => String::new(),
                        _ => key.into(),
                    },
                    font_size: Some(TextSize::Px(if key == '⇄' { 20.0 } else { 28.0 })),
                    ..Element::new(Kind::Text)
                },
            };
            tree.append(id, label);
        }
    }
    page
}

pub fn spawn(surfaces: &mut SurfaceSpawner) -> Surface {
    let size = Vec2::new(WIDTH, WIDTH * SIZE.y / SIZE.x);
    let pixels = (SIZE * SCALE).as_uvec2();
    let surface = surfaces.spawn("VR keyboard", pixels, SCALE, size);
    let mut tree = Tree::new(Element {
        width: Some(Length::Fill),
        height: Some(Length::Fill),
        background: Some(Token::Surface),
        border: Some(Space::Px(1.0)),
        border_color: Some(Token::Line),
        radius: Some(Space::Px(28.0)),
        align: Some(Align::Center),
        justify: Some(Justify::Center),
        ..Element::new(Kind::Box)
    });
    let mut keys = Vec::new();
    let pages = [(LETTERS, "#+="), (SYMBOLS, "abc")]
        .map(|(rows, turn)| add_page(&mut tree, rows, turn, &mut keys));
    surfaces
        .commands
        .spawn((
            Name::new("Keyboard"),
            Node {
                width: percent(100),
                height: percent(100),
                display: Display::None,
                ..default()
            },
            UiRoot {
                tree,
                theme: green_islands(),
                assets: String::new(),
                tab_group: 0,
                see_through: true,
            },
            UiTargetCamera(surface.camera),
            Pieces(Vec::new()),
            Keyboard {
                input: None,
                keys,
                pages,
                symbols: false,
                shift: Shift::Off,
                after: None,
                repeats: None,
            },
        ))
        // Pressing a key leaves the focus on the input.
        .observe(|mut ask: On<AcquireFocus>| ask.propagate(false));
    surface
}

fn open(
    press: On<PointerPress>,
    inputs: Query<(), With<EditableText>>,
    mut keyboard: Single<&mut Keyboard>,
) {
    if press.button == PointerButton::Primary
        && LASERS.contains(&press.pointer.id)
        && inputs.contains(press.entity)
    {
        keyboard.input = Some(press.entity);
    }
}

fn feel(
    press: On<PointerPress>,
    keys: Query<(), With<ActivateOnPress>>,
    mut buzz: MessageWriter<Buzz>,
) {
    if keys.contains(press.entity)
        && let Some(hand) = LASERS.iter().position(|laser| *laser == press.pointer.id)
    {
        buzz.write(Buzz(hand));
    }
}

/// Opens the keyboard while the input that was pressed has the focus and shows, and closes it.
pub fn show(
    keyboard: Single<(&mut UiRoot, &mut Node, &mut Keyboard, &Drawn)>,
    mut panel: ResMut<Panel>,
    focus: Res<InputFocus>,
    inputs: Query<&InheritedVisibility, With<EditableText>>,
    window: Single<Entity, With<PrimaryWindow>>,
    mut cameras: Query<&mut Camera>,
    mut quads: Query<&mut Visibility>,
    mut pointer: MessageWriter<PointerInput>,
    mut send: MessageWriter<KeyboardInput>,
    mut commands: Commands,
) {
    let (mut ui, mut node, mut keyboard, drawn) = keyboard.into_inner();
    let input = keyboard.input.filter(|_| panel.open);
    let typing = input.is_some_and(|input| {
        focus.get() == Some(input) && inputs.get(input).is_ok_and(|shows| shows.get())
    });
    if typing != panel.typing {
        panel.typing = typing;
        node.display = match typing {
            true => Display::Flex,
            false => Display::None,
        };
        if let Ok(mut camera) = cameras.get_mut(panel.keyboard.camera) {
            camera.is_active = typing;
        }
        if let Ok(mut quad) = quads.get_mut(panel.keyboard.quad) {
            *quad = match typing {
                true => Visibility::Visible,
                false => Visibility::Hidden,
            };
        }
        let keys = keyboard.keys.iter().filter_map(|(id, _)| drawn.entity(*id));
        for key in keys {
            match typing {
                true => _ = commands.entity(key).insert(ActivateOnPress),
                // It may still be held, and a pressed one ignores its next press.
                false => _ = commands.entity(key).remove::<Pressed>(),
            }
        }
        if !typing {
            panel.let_go_keys(&mut pointer);
            keyboard.set_shift(Shift::Off, *window, &mut send);
            keyboard.input = None;
            keyboard.symbols = false;
            keyboard.after = None;
            keyboard.repeats = None;
        }
    }
    if !keyboard.is_changed() {
        return;
    }
    let tree = &mut ui.tree;
    for (page, symbols) in keyboard.pages.into_iter().zip([false, true]) {
        change(tree, page, |e| e.hidden = symbols != keyboard.symbols);
    }
    let shift = keyboard.shift != Shift::Off;
    for &(id, key) in &keyboard.keys {
        if key == '⇧' {
            change(tree, id, |e| {
                e.background = Some(if shift { Token::Accent } else { Token::Raised });
                e.color = shift.then_some(Token::Background);
            });
        } else if key.is_ascii_lowercase() {
            let label = tree.children(id)[0];
            change(tree, label, |e| e.text = shifted(key, shift).into());
        }
    }
}

fn shifted(key: char, shift: bool) -> char {
    match shift {
        true => key.to_ascii_uppercase(),
        false => key,
    }
}

impl Keyboard {
    fn set_shift(&mut self, to: Shift, window: Entity, send: &mut MessageWriter<KeyboardInput>) {
        let state = match (self.shift == Shift::Off, to == Shift::Off) {
            (true, false) => Some(ButtonState::Pressed),
            (false, true) => Some(ButtonState::Released),
            _ => None,
        };
        send.write_batch(state.map(|state| KeyboardInput {
            key_code: KeyCode::ShiftLeft,
            logical_key: Key::Shift,
            state,
            text: None,
            repeat: false,
            window,
        }));
        self.shift = to;
    }

    /// Types a key as a real keyboard would.
    fn send(&self, key: char, window: Entity, send: &mut MessageWriter<KeyboardInput>) {
        let (key_code, logical_key) = match key {
            '⌫' => (KeyCode::Backspace, Key::Backspace),
            '⎘' => (KeyCode::Paste, Key::Paste),
            '⏎' => (KeyCode::Enter, Key::Enter),
            '←' => (KeyCode::ArrowLeft, Key::ArrowLeft),
            '→' => (KeyCode::ArrowRight, Key::ArrowRight),
            // As Steam's keyboard does, so no shortcut takes it for its key.
            _ => (
                KeyCode::Unidentified(NativeKeyCode::Unidentified),
                Key::Unidentified(NativeKey::Unidentified),
            ),
        };
        let text = matches!(key_code, KeyCode::Unidentified(_)).then(|| match key {
            '␣' => " ".into(),
            _ => shifted(key, self.shift != Shift::Off).to_string().into(),
        });
        for state in [ButtonState::Pressed, ButtonState::Released] {
            send.write(KeyboardInput {
                key_code,
                logical_key: logical_key.clone(),
                state,
                text: text.clone().filter(|_| state.is_pressed()),
                repeat: false,
                window,
            });
        }
    }
}

/// Does what the pressed keys do.
pub fn press(
    mut events: MessageReader<Event>,
    keyboard: Single<(Entity, &mut Keyboard, &Drawn)>,
    pressed: Query<(), With<Pressed>>,
    window: Single<Entity, With<PrimaryWindow>>,
    time: Res<Time<Real>>,
    mut focus: ResMut<InputFocus>,
    mut send: MessageWriter<KeyboardInput>,
    mut commands: Commands,
) {
    let (root, mut keyboard, drawn) = keyboard.into_inner();
    let now = time.elapsed();
    if let Some(after) = keyboard.after {
        keyboard.after = None;
        match after {
            After::EndShift => keyboard.set_shift(Shift::Off, *window, &mut send),
            After::Close => focus.clear(),
        }
    }
    if let Some((id, key, at)) = keyboard.repeats {
        if !drawn.entity(id).is_some_and(|key| pressed.contains(key)) {
            keyboard.repeats = None;
        } else if now >= at {
            keyboard.send(key, *window, &mut send);
            keyboard.repeats = Some((id, key, now + REPEATS_EVERY));
        }
    }
    for event in events.read().filter(|e| e.root == root) {
        let found = keyboard.keys.iter().find(|(id, _)| *id == event.element);
        let Some(&(id, key)) = found.filter(|_| event.kind == EventKind::Activate) else {
            continue;
        };
        match key {
            '⇧' => {
                let to = match keyboard.shift {
                    Shift::Off => Shift::Once,
                    Shift::Once => Shift::On,
                    Shift::On => Shift::Off,
                };
                keyboard.set_shift(to, *window, &mut send);
            }
            '⇄' => {
                keyboard.symbols = !keyboard.symbols;
                // The page that hides never sees its keys let go, and a pressed one ignores its
                // next press.
                let keys = keyboard.keys.iter().filter_map(|(id, _)| drawn.entity(*id));
                for key in keys {
                    commands.entity(key).remove::<Pressed>();
                }
            }
            '⌄' => focus.clear(),
            _ => {
                if key == '⎘' {
                    // Bevy doesn't paste with Shift held.
                    keyboard.set_shift(Shift::Off, *window, &mut send);
                }
                keyboard.send(key, *window, &mut send);
                if matches!(key, '⌫' | '←' | '→') {
                    keyboard.repeats = Some((id, key, now + REPEATS_AFTER));
                }
                if key == '⏎' {
                    keyboard.after = Some(After::Close);
                } else if keyboard.shift == Shift::Once {
                    keyboard.after = Some(After::EndShift);
                }
            }
        }
    }
}

/// Places the keyboard as it opens, below the panel as seen from the head `H`.
pub fn place<H: Component>(
    panel: Res<Panel>,
    head: Single<&GlobalTransform, With<H>>,
    places: Query<&GlobalTransform>,
    mut transforms: Query<&mut Transform>,
    mut placed: Local<bool>,
) {
    if panel.typing && !*placed {
        let quads = [panel.surface.quad, panel.keyboard.quad];
        if let (Ok(above), Ok(mut quad)) = (places.get(quads[0]), transforms.get_mut(quads[1])) {
            *quad = below(above, head.translation());
        }
    }
    *placed = panel.typing;
}

fn below(panel: &GlobalTransform, eyes: Vec3) -> Transform {
    let edge = panel.transform_point(Vec3::NEG_Y / 2.0) - eyes;
    let level = Vec3::new(edge.x, 0.0, edge.z);
    let height = WIDTH * SIZE.y / SIZE.x;
    let middle =
        (-edge.y).atan2(level.length()) + BELOW_PANEL.to_radians() + (height / 2.0).atan2(DISTANCE);
    let (sin, cos) = middle.min(LOWEST.to_radians()).sin_cos();
    let toward = level.normalize_or(panel.back().as_vec3()) * cos - Vec3::Y * sin;
    // As near as the panel, and as large as seen from the eyes, so the panel never covers it.
    let distance = DISTANCE.min(level.length());
    let size = Vec2::new(WIDTH, height) * distance / DISTANCE;
    let mut place =
        Transform::from_translation(eyes + toward * distance).with_scale(size.extend(1.0));
    // It faces +Z, so it faces the eyes when its -Z points away.
    place.look_to(toward, Vec3::Y);
    place.rotate_local_x(-TILT.to_radians());
    place
}

#[cfg(test)]
pub(crate) mod tests {
    use bevy::ecs::system::RunSystemOnce;
    use bevy::time::TimeUpdateStrategy;
    use bevy::ui::UiGlobalTransform;

    use super::*;
    use crate::added_portals::OpenPortal;
    use crate::nav::find;
    use crate::panels::{Button, Hand, Hands};
    use crate::places::Travel;
    use crate::settings_screen::SettingsScreen;
    use crate::top_bar::TopBar;
    use crate::vr_ui::tests::{in_headset_with, press as activate};
    use crate::vr_ui::{GoBack, PanelMenu};

    #[derive(Component)]
    struct Head;

    const EYES: Vec3 = Vec3::new(0.0, 1.6, 0.0);

    /// What each hand aims at, and whether it holds its trigger and its grip.
    #[derive(Clone, Copy, Resource)]
    struct Holding([(Vec3, bool, bool); 2]);

    pub(crate) const NOTHING: Vec3 = Vec3::new(0.0, 9.0, 0.0);
    const REST: (Vec3, bool, bool) = (NOTHING, false, false);
    const LEFT: usize = 0;
    pub(crate) const RIGHT: usize = 1;

    /// An app with the headset's menu open, or its page if `place` is only that, and two hands.
    fn at(place: &str) -> App {
        at_with(place, |_| {})
    }

    pub(crate) fn at_with(place: &str, setup: impl FnOnce(&mut App)) -> App {
        let mut app = in_headset_with(place, setup);
        app.insert_resource(Holding([REST; 2]))
            // However slow the computer, no key is held for long unless a test passes time.
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::ZERO))
            .add_systems(Update, super::place::<Head>.after(show));
        app.world_mut()
            .spawn((Head, Transform::from_translation(EYES)));
        let open = |mut panel: ResMut<Panel>, mut quads: Query<&mut Transform>| {
            panel.place(EYES, Vec3::NEG_Z, &mut quads);
        };
        app.world_mut().run_system_once(open).unwrap();
        (0..3).for_each(|_| app.update());
        app
    }

    /// Moves a hand and lets it act, then the app see to it. Returns which hands have a laser.
    pub(crate) fn hold(app: &mut App, hand: usize, does: (Vec3, bool, bool)) -> [bool; 2] {
        let was = *app.world().resource::<Holding>();
        let mut holding = was;
        holding.0[hand] = does;
        app.insert_resource(holding);
        let act = move |mut hands: Hands| {
            hands.act([0, 1].map(|hand| {
                let [now, was] = [holding, was].map(|holding| holding.0[hand]);
                let from = EYES + Vec3::X * (hand as f32 - 0.5) / 2.0;
                let button = |held, was: bool| Button {
                    pressed: held && !was,
                    held,
                };
                Hand {
                    aim: Ray3d::new(from, Dir3::new(now.0 - from).unwrap()),
                    trigger: button(now.1, was.1),
                    grip: button(now.2, was.2),
                }
            }))
        };
        let lands = app.world_mut().run_system_once(act).unwrap();
        (0..4).for_each(|_| app.update());
        lands.map(|lands| lands.is_some())
    }

    fn pass(app: &mut App, time: Duration) {
        app.insert_resource(TimeUpdateStrategy::ManualDuration(time));
        app.update();
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::ZERO));
        (0..2).for_each(|_| app.update());
    }

    pub(crate) fn pull(app: &mut App, hand: usize, at: Vec3) {
        for trigger in [false, true, false] {
            hold(app, hand, (at, trigger, false));
        }
    }

    /// Where the middle of an element drawn on one of the surfaces is in the world.
    fn spot(app: &mut App, entity: Entity, surface: fn(&Panel) -> &Surface) -> Vec3 {
        let panel = app.world().resource::<Panel>();
        let quad = app.world().get::<GlobalTransform>(surface(panel).quad);
        let at = app.world().get::<UiGlobalTransform>(entity).unwrap();
        surface(panel).spot(quad.unwrap(), at.translation)
    }

    pub(crate) fn element<T: Component>(app: &mut App, id: &str) -> Vec3 {
        let mut roots = app
            .world_mut()
            .query_filtered::<(&UiRoot, &Drawn), With<T>>();
        let (ui, drawn) = roots.single(app.world()).unwrap();
        let entity = drawn.entity(find(&ui.tree, id)).unwrap();
        spot(app, entity, |panel| &panel.surface)
    }

    /// Where a key is, on the page that shows.
    fn key(app: &mut App, key: char) -> Vec3 {
        let mut keyboards = app.world_mut().query::<(&Keyboard, &Drawn)>();
        let (keyboard, drawn) = keyboards.single(app.world()).unwrap();
        let mut found = keyboard.keys.iter().filter(|(_, k)| *k == key);
        let shows = |id: Id| {
            let entity = drawn.entity(id).unwrap();
            let visible = app.world().get::<InheritedVisibility>(entity).unwrap();
            visible.get().then_some(entity)
        };
        let entity = found.find_map(|(id, _)| shows(*id));
        let entity = entity.unwrap_or_else(|| panic!("no {key} shows"));
        spot(app, entity, |panel| &panel.keyboard)
    }

    pub(crate) fn tap(app: &mut App, keys: &str) {
        for (at, name) in keys.chars().enumerate() {
            let key = key(app, name);
            pull(app, at % 2, key);
        }
    }

    pub(crate) fn typing(app: &App) -> bool {
        app.world().resource::<Panel>().typing
    }

    fn typed(app: &App) -> String {
        let input = app.world().resource::<InputFocus>().get().unwrap();
        let input = app.world().get::<EditableText>(input).unwrap();
        input.value().to_string()
    }

    /// An app whose keyboard is open for the menu's address.
    fn at_address() -> App {
        let mut app = at("");
        let address = element::<PanelMenu>(&mut app, "address");
        pull(&mut app, RIGHT, address);
        assert!(typing(&app));
        app
    }

    #[test]
    fn a_laser_on_an_input_opens_the_keyboard_and_nothing_else_does() {
        let mut app = at("");
        let focus = |app: &mut App, id: &str| {
            let mut bars = app
                .world_mut()
                .query_filtered::<(&UiRoot, &Drawn), With<TopBar>>();
            let (ui, drawn) = bars.single(app.world()).unwrap();
            let input = drawn.entity(find(&ui.tree, id)).unwrap();
            app.insert_resource(InputFocus::from_entity(input));
            (0..3).for_each(|_| app.update());
        };
        focus(&mut app, "address");
        assert!(!typing(&app));
        let address = element::<PanelMenu>(&mut app, "address");
        pull(&mut app, RIGHT, address);
        assert!(typing(&app));
    }

    #[test]
    fn both_hands_type_and_the_input_keeps_the_focus() {
        #[derive(Resource, Default)]
        struct Felt(Vec<usize>);
        let mut app = at_address();
        app.init_resource::<Felt>().add_systems(
            Last,
            |mut asked: MessageReader<Buzz>, mut felt: ResMut<Felt>| {
                felt.0.extend(asked.read().map(|buzz| buzz.0));
            },
        );
        // What was there is selected, so the first key replaces it.
        tap(&mut app, "ab");
        assert_eq!(typed(&app), "ab");
        let [c, d] = ['c', 'd'].map(|name| key(&mut app, name));
        assert_eq!(hold(&mut app, LEFT, (c, true, false)), [true, true]);
        hold(&mut app, RIGHT, (d, true, false));
        assert_eq!(typed(&app), "abcd");
        assert_eq!(app.world().resource::<Felt>().0, [LEFT, RIGHT, LEFT, RIGHT]);
    }

    #[test]
    fn it_has_every_printable_ascii_character() {
        let keys = [LETTERS, SYMBOLS].concat().concat();
        for name in '!'..='~' {
            assert!(keys.contains(name.to_ascii_lowercase()), "{name}");
        }
        let mut app = at_address();
        tap(&mut app, "a␣/⇄#_⇄b");
        assert_eq!(typed(&app), "a /#_b");
    }

    #[test]
    fn shift_is_for_one_key_or_stays_on_after_two_presses() {
        let mut app = at_address();
        tap(&mut app, "⇧aa");
        assert_eq!(typed(&app), "Aa");
        tap(&mut app, "⇧⇧aa⇧a");
        assert_eq!(typed(&app), "AaAAa");
        tap(&mut app, "⇧⌄");
        assert!(!typing(&app));
        let keys = app.world().resource::<ButtonInput<KeyCode>>();
        assert!(!keys.pressed(KeyCode::ShiftLeft));
    }

    #[test]
    fn a_held_backspace_repeats_until_its_let_go() {
        let mut app = at_address();
        tap(&mut app, "abcdef");
        let back = key(&mut app, '⌫');
        hold(&mut app, LEFT, (back, true, false));
        assert_eq!(typed(&app), "abcde");
        pass(&mut app, REPEATS_AFTER);
        pass(&mut app, REPEATS_EVERY);
        assert_eq!(typed(&app), "abc");
        hold(&mut app, LEFT, (back, false, false));
        pass(&mut app, REPEATS_AFTER);
        assert_eq!(typed(&app), "abc");
    }

    #[test]
    fn turning_to_the_symbols_leaves_no_key_pressed() {
        let mut app = at_address();
        tap(&mut app, "⇄#⇄ab⇄!⇄cdef");
        assert_eq!(typed(&app), "#ab!cdef");
        let back = key(&mut app, '⌫');
        hold(&mut app, LEFT, (back, true, false));
        let turn = key(&mut app, '⇄');
        pull(&mut app, RIGHT, turn);
        hold(&mut app, LEFT, (back, false, false));
        pass(&mut app, REPEATS_AFTER);
        assert_eq!(typed(&app), "#ab!cde");
    }

    #[test]
    fn a_press_beside_it_closes_it_and_still_acts_on_letting_go() {
        let mut app = at_address();
        let settings = element::<PanelMenu>(&mut app, "settings");
        for (held, sheet) in [(true, false), (false, true)] {
            hold(&mut app, RIGHT, (settings, held, false));
            assert!(!typing(&app));
            assert_eq!(app.world().resource::<Panel>().sheet, sheet);
        }
    }

    #[test]
    fn it_is_never_behind_a_near_panel() {
        for distance in [0.5, 1.0, 4.0] {
            let at = EYES + Vec3::NEG_Z * distance;
            let panel = Transform::from_translation(at).with_scale(Vec3::new(2.0, 1.25, 1.0));
            let quad = below(&panel.into(), EYES);
            for corner in [Vec3::ONE, Vec3::new(1.0, -1.0, 1.0)] {
                assert!(quad.transform_point(corner / 2.0).z > -distance);
            }
        }
    }

    #[derive(Resource, Default)]
    struct Asked {
        travel: Vec<String>,
        portals: Vec<String>,
    }

    fn note_asked(
        mut travel: MessageReader<Travel>,
        mut portals: MessageReader<OpenPortal>,
        mut asked: ResMut<Asked>,
    ) {
        (asked.travel).extend(travel.read().map(|travel| travel.target.clone()));
        (asked.portals).extend(portals.read().map(|portal| portal.0.clone()));
    }

    #[test]
    fn enter_goes_to_the_address_and_with_shift_opens_a_portal() {
        for (keys, goes) in [("a.b⏎", true), ("a.b⇧⏎", false)] {
            let mut app = at_address();
            app.init_resource::<Asked>().add_systems(Last, note_asked);
            tap(&mut app, keys);
            assert!(!typing(&app));
            let asked = app.world().resource::<Asked>();
            let (does, doesnt) = match goes {
                true => (&asked.travel, &asked.portals),
                false => (&asked.portals, &asked.travel),
            };
            assert_eq!(*does, ["a.b"]);
            assert!(doesnt.is_empty());
        }
    }

    #[test]
    fn enter_closes_it_in_settings_too_and_works_again_the_next_time() {
        let mut app = at("");
        activate::<PanelMenu>(&mut app, "settings");
        activate::<SettingsScreen>(&mut app, "to_general");
        for _ in 0..2 {
            let home = element::<SettingsScreen>(&mut app, "home");
            pull(&mut app, RIGHT, home);
            assert!(typing(&app));
            let enter = key(&mut app, '⏎');
            hold(&mut app, RIGHT, (enter, true, false));
            assert!(!typing(&app));
            hold(&mut app, RIGHT, REST);
        }
    }

    #[test]
    fn closing_or_turning_the_panel_closes_it_and_it_waits_for_another_press() {
        let mut app = at("ui-test");
        let turn = |app: &mut App, page: bool| {
            let turn = move |mut panel: ResMut<Panel>, mut pointer: MessageWriter<PointerInput>| {
                panel.turn_to(page, &mut pointer);
            };
            app.world_mut().run_system_once(turn).unwrap();
            (0..3).for_each(|_| app.update());
        };
        turn(&mut app, false);
        let address = element::<PanelMenu>(&mut app, "address");
        pull(&mut app, RIGHT, address);
        assert!(typing(&app));
        turn(&mut app, true);
        assert!(!typing(&app));
        turn(&mut app, false);
        assert!(!typing(&app));
        pull(&mut app, RIGHT, address);
        assert!(typing(&app));
        let close = |mut panel: ResMut<Panel>, mut pointer: MessageWriter<PointerInput>| {
            panel.close(&mut pointer);
        };
        app.world_mut().run_system_once(close).unwrap();
        (0..3).for_each(|_| app.update());
        assert!(!typing(&app));
    }

    #[test]
    fn back_closes_it_before_what_is_under_it() {
        let mut app = at_address();
        app.world_mut().write_message(GoBack);
        (0..3).for_each(|_| app.update());
        assert!(!typing(&app) && app.world().resource::<Panel>().open);
    }

    #[test]
    fn a_miss_and_the_grip_do_nothing_while_typing() {
        let mut app = at_address();
        tap(&mut app, "a");
        pull(&mut app, LEFT, NOTHING);
        let b = key(&mut app, 'b');
        hold(&mut app, LEFT, (b, false, true));
        hold(&mut app, LEFT, REST);
        assert!(typing(&app));
        assert_eq!(typed(&app), "a");
    }

    #[test]
    fn a_press_stays_on_what_it_began_on() {
        let mut app = at_address();
        tap(&mut app, "a");
        let address = element::<PanelMenu>(&mut app, "address");
        let b = key(&mut app, 'b');
        hold(&mut app, LEFT, (address, true, false));
        hold(&mut app, LEFT, (b, true, false));
        hold(&mut app, LEFT, (b, false, false));
        assert!(typing(&app));
        assert_eq!(typed(&app), "a");
    }

    #[test]
    fn without_it_the_one_laser_changes_hands() {
        let mut app = at("");
        let settings = element::<PanelMenu>(&mut app, "settings");
        let off = (settings, false, false);
        assert_eq!(hold(&mut app, LEFT, off), [false, true]);
        assert_eq!(hold(&mut app, LEFT, (settings, true, false)), [true, false]);
        let panel = app.world().resource::<Panel>();
        assert!(panel.holds(LEFT) && !panel.holds(RIGHT));
    }

    #[test]
    fn a_grip_right_clicks_on_the_panel() {
        #[derive(Resource, Default)]
        struct Clicks(Vec<PointerButton>);
        let mut app = at("");
        app.init_resource::<Clicks>().add_observer(
            |press: On<PointerPress>, mut clicks: ResMut<Clicks>| {
                if press.entity == press.original_event_target() {
                    clicks.0.push(press.button);
                }
            },
        );
        let settings = element::<PanelMenu>(&mut app, "settings");
        hold(&mut app, RIGHT, (settings, false, true));
        assert_eq!(
            app.world().resource::<Clicks>().0,
            [PointerButton::Secondary]
        );
    }
}
