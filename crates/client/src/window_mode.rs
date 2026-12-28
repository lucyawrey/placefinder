use bevy::ecs::system::SystemParam;
use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow, WindowMode};
use bevy_mod_xr::session::{XrState, session_running};
use place::Text;
use ui::{Color as Token, Element, Event, EventKind, IconName, Tree, UiRoot};

use crate::frame::{Fullscreen, Lights, Maximize};
use crate::keybinds::Keybind;
use crate::menu::{CloseMenu, MenuOpen, MenuPlugin};
use crate::nav::{self, change, find, read, set_tooltips};
use crate::places::{Arrived, Status};
use crate::player::{Mode, Player};
use crate::settings::{EnterOpens, Immersive, ImmersiveInVr, Saving};
use crate::settings_screen::SettingsOpen;
use crate::theme::green_islands;
use crate::top_bar::Pieces;

/// Immersive mode, which hides the top bar so only the Place shows, and the buttons for the
/// window that the app's pieces share. In a Place that leaves the mouse free, a small piece in the
/// corner has the ways out.
pub struct WindowModePlugin;

impl Plugin for WindowModePlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<Maximize>()
            .add_message::<Fullscreen>()
            .add_message::<AppExit>()
            .init_resource::<Immersive>()
            .init_resource::<ImmersiveInVr>()
            .init_resource::<EnterOpens>()
            .init_resource::<Lights>()
            .init_resource::<Saving>()
            .init_resource::<SettingsOpen>()
            .add_plugins(MenuPlugin)
            .add_systems(Startup, spawn)
            .add_systems(
                Update,
                (act.after(nav::act), (show_buttons, show, hint).after(act)),
            );
    }
}

/// Whether the window is in immersive mode now. It has a mode of its own while a headset is in use.
#[derive(SystemParam)]
pub struct IsImmersive<'w> {
    immersive: Res<'w, Immersive>,
    in_vr: Res<'w, ImmersiveInVr>,
    headset: Option<Res<'w, XrState>>,
}

impl IsImmersive<'_> {
    pub fn on(&self) -> bool {
        match self.in_headset() {
            true => self.in_vr.0,
            false => self.immersive.0,
        }
    }

    pub fn in_headset(&self) -> bool {
        session_running(self.headset.as_ref().map(Res::clone))
    }
}

/// Switches the mode the window is in now.
#[derive(SystemParam)]
pub struct Modes<'w> {
    immersive: ResMut<'w, Immersive>,
    in_vr: ResMut<'w, ImmersiveInVr>,
    headset: Option<Res<'w, XrState>>,
}

impl Modes<'_> {
    fn switch(&mut self, saving: &mut Saving) {
        if session_running(self.headset.as_ref().map(Res::clone)) {
            let on = !self.in_vr.0;
            self.in_vr.turn(on, saving);
        } else {
            let on = !self.immersive.0;
            self.immersive.turn(on, saving);
        }
    }
}

/// On a root with the window's buttons from `window_buttons.cml`.
#[derive(Component)]
pub struct Buttons;

impl Buttons {
    pub fn add(tree: &mut Tree) -> Buttons {
        set_tooltips(
            tree,
            &[
                ("minimize", Text::minimize_window),
                ("maximize", Text::maximize_window),
                ("close", Text::close_window),
            ],
        );
        let buttons = find(tree, "window_buttons");
        tree.update(buttons, |e| e.hidden = cfg!(target_os = "macos"));
        Buttons
    }
}

#[derive(Component)]
struct Corner;

/// How long the hint shows, in seconds.
const HINT: f32 = 5.0;

fn spawn(mut commands: Commands) {
    let mut tree = read("corner.cml", include_str!("corner.cml"));
    let buttons = Buttons::add(&mut tree);
    set_tooltips(
        &mut tree,
        &[
            ("menu", Text::menu),
            ("portals", Text::portals_or_go),
            ("settings", Text::settings),
            ("mode", Text::browser_mode),
        ],
    );
    let hint = find(&tree, "hint_text");
    tree.update(hint, |e| e.text = Text::menu_hint.get().into());
    let pieces = Pieces(vec![find(&tree, "corner")]);
    commands.spawn((
        Name::new("Corner"),
        Node {
            position_type: PositionType::Absolute,
            width: percent(100),
            display: Display::None,
            ..default()
        },
        // Over the menu and settings.
        GlobalZIndex(2),
        Pickable::IGNORE,
        UiRoot {
            tree,
            theme: green_islands(),
            assets: String::new(),
            tab_group: -1,
            see_through: true,
        },
        Corner,
        buttons,
        pieces,
    ));
}

/// Does what the app's buttons for the window, its modes and its screens ask for.
pub fn act(
    mut events: MessageReader<Event>,
    roots: Query<&UiRoot, With<Pieces>>,
    keys: Res<ButtonInput<KeyCode>>,
    mut modes: Modes,
    mut enter: ResMut<EnterOpens>,
    mut menu: ResMut<MenuOpen>,
    mut settings: ResMut<SettingsOpen>,
    mut saving: ResMut<Saving>,
    mut focus: ResMut<InputFocus>,
    mut player: Option<Single<&mut Player>>,
    mut window: Option<Single<&mut Window, With<PrimaryWindow>>>,
    mut maximize: MessageWriter<Maximize>,
    mut fullscreen: MessageWriter<Fullscreen>,
    mut close_menu: MessageWriter<CloseMenu>,
    mut exit: MessageWriter<AppExit>,
) {
    if !cfg!(target_os = "macos")
        && keys.just_pressed(KeyCode::F11)
        && Keybind::held(KeyCode::F11, &keys).types()
    {
        fullscreen.write(Fullscreen);
    }
    for event in events.read() {
        let (Ok(ui), EventKind::Activate) = (roots.get(event.root), &event.kind) else {
            continue;
        };
        match ui.tree.element(event.element).id.as_str() {
            "flying" => {
                if let Some(player) = &mut player {
                    match player.mode() {
                        Mode::Noclip => player.noclip(false),
                        _ => player.fly(false),
                    }
                }
            }
            "mode" => {
                modes.switch(&mut saving);
                menu.0 = false;
                focus.clear();
            }
            "menu" => menu.0 = true,
            "back_to_place" => _ = close_menu.write(CloseMenu),
            "settings" => settings.0 = !settings.0,
            "portals" => {
                let on = !enter.0;
                enter.turn(on, &mut saving);
            }
            "minimize" => {
                if let Some(window) = &mut window {
                    window.set_minimized(true);
                }
            }
            "maximize" => _ = maximize.write(Maximize),
            "fullscreen" => _ = fullscreen.write(Fullscreen),
            "close" | "quit" => _ = exit.write(AppExit::Success),
            _ => {}
        }
    }
}

/// Shows whether what a button turns on is on.
pub fn show_on(tree: &mut Tree, button: &str, on: bool) {
    let icon = find(tree, &format!("{button}_icon"));
    let button = find(tree, button);
    change(tree, button, |e| e.background = on.then_some(Token::Raised));
    change(tree, icon, |e| e.color = on.then_some(Token::Accent));
}

/// Whether the window fills the screen, with nothing of the system's around it.
pub fn is_fullscreen(window: &Window) -> bool {
    window.mode != WindowMode::Windowed
}

fn show_buttons(
    mut roots: Query<&mut UiRoot, With<Buttons>>,
    lights: Res<Lights>,
    window: Single<&Window, With<PrimaryWindow>>,
) {
    let fullscreen = is_fullscreen(&window);
    for mut ui in &mut roots {
        let tree = &mut ui.tree;
        let mut set = |id: &str, to: &dyn Fn(&mut Element)| {
            let id = find(tree, id);
            change(tree, id, to);
        };
        set("window_buttons_space", &|e| e.hidden = !lights.0);
        set("fullscreen", &|e| {
            e.tooltip = fullscreen_text(fullscreen).get().into();
        });
        set("fullscreen_icon", &|e| {
            e.icon = Some(fullscreen_icon(fullscreen));
        });
    }
}

pub fn fullscreen_text(fullscreen: bool) -> Text {
    match fullscreen {
        true => Text::leave_fullscreen,
        false => Text::fullscreen,
    }
}

pub fn fullscreen_icon(fullscreen: bool) -> IconName {
    match fullscreen {
        true => IconName::Minimize,
        false => IconName::Maximize,
    }
}

/// Shows the corner's piece in a Place that leaves the mouse free, and over the menu and settings,
/// where it has what the top bar's right end does.
fn show(
    corner: Single<(&mut UiRoot, &mut Node), With<Corner>>,
    immersive: IsImmersive,
    menu: Res<MenuOpen>,
    settings: Res<SettingsOpen>,
    enter: Res<EnterOpens>,
    status: Res<Status>,
) {
    let (mut ui, mut node) = corner.into_inner();
    let display = match immersive.on() {
        true => Display::Flex,
        false => Display::None,
    };
    if node.display != display {
        node.display = display;
    }
    let screen = menu.0 || settings.0;
    let tree = &mut ui.tree;
    let mut set = |id: &str, to: &dyn Fn(&mut Element)| {
        let id = find(tree, id);
        change(tree, id, to);
    };
    set("corner", &|e| {
        e.hidden = !screen && status.captures_mouse() && !immersive.in_headset();
    });
    set("menu", &|e| e.hidden = screen);
    for id in ["portals", "settings"] {
        set(id, &|e| e.hidden = !screen);
    }
    // Beside the system's own buttons on macOS, unless it's in the top bar's place.
    let beside_lights = cfg!(target_os = "macos") && !screen;
    set("lights_room", &|e| e.hidden = !beside_lights);
    show_on(tree, "settings", settings.0);
    show_on(tree, "portals", enter.0);
    let all = tree.root();
    change(tree, all, |e| {
        e.justify = Some(match beside_lights {
            true => ui::Justify::Start,
            false => ui::Justify::End,
        });
    });
}

/// Says for a moment that Escape opens the menu, once the player looks around in a Place they just
/// arrived in, or in the mode they just turned on, until they've pressed it once.
fn hint(
    mut corner: Single<&mut UiRoot, With<Corner>>,
    immersive: IsImmersive,
    mode: Res<Immersive>,
    keys: Res<ButtonInput<KeyCode>>,
    time: Res<Time<Real>>,
    mut arrived: MessageReader<Arrived>,
    cursor: Single<&CursorOptions, With<PrimaryWindow>>,
    mut left: Local<f32>,
    mut known: Local<bool>,
) {
    *known |= immersive.on() && keys.just_pressed(KeyCode::Escape);
    if arrived.read().count() > 0 || mode.is_changed() {
        *left = HINT;
    }
    let captured = cursor.grab_mode != CursorGrabMode::None;
    let shown = immersive.on() && captured && !*known && *left > 0.0;
    if shown {
        *left -= time.delta_secs();
    }
    let hint = find(&corner.tree, "hint");
    change(&mut corner.tree, hint, |e| e.hidden = !shown);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::menu::tests::{escape, exploring};
    use crate::places::tests::{example, hold_key, tap, travel};
    use crate::top_bar::TopBar;

    /// Whether the root with `T` shows, and its element `id`.
    fn shown<T: Component>(app: &mut App, id: &str) -> (bool, bool) {
        let mut roots = app
            .world_mut()
            .query_filtered::<(&UiRoot, &Node), With<T>>();
        let (ui, node) = roots.single(app.world()).unwrap();
        let element = ui.tree.element(find(&ui.tree, id));
        (node.display != Display::None, !element.hidden)
    }

    fn press<T: Component>(app: &mut App, id: &str) {
        let mut roots = (app.world_mut()).query_filtered::<(Entity, &UiRoot), With<T>>();
        let (root, ui) = roots.single(app.world()).unwrap();
        let element = find(&ui.tree, id);
        app.world_mut().write_message(Event {
            root,
            element,
            kind: EventKind::Activate,
        });
        app.update();
        app.update();
    }

    #[test]
    fn the_corner_has_the_ways_out_in_a_place_that_leaves_the_mouse_free() {
        let mut app = exploring(true);
        app.update();
        assert_eq!(shown::<Corner>(&mut app, "corner"), (true, false));
        escape(&mut app);
        assert_eq!(shown::<Corner>(&mut app, "corner"), (true, true));
        assert_eq!(shown::<Corner>(&mut app, "settings"), (true, true));
        assert_eq!(shown::<Corner>(&mut app, "menu"), (true, false));
        travel(&mut app, &example("ui-test"));
        (0..3).for_each(|_| app.update());
        assert_eq!(shown::<Corner>(&mut app, "corner"), (true, true));
        assert_eq!(shown::<Corner>(&mut app, "settings"), (true, false));
        assert_eq!(shown::<Corner>(&mut app, "menu"), (true, true));
    }

    #[test]
    fn the_menus_hint_never_shows_again_once_escape_was_pressed() {
        let mut app = exploring(true);
        app.update();
        assert!(shown::<Corner>(&mut app, "hint").1);
        escape(&mut app);
        escape(&mut app);
        app.world_mut().resource_mut::<Immersive>().set_changed();
        app.update();
        assert!(!shown::<Corner>(&mut app, "hint").1);
    }

    #[test]
    fn the_mode_button_changes_which_ui_shows() {
        let mut app = exploring(true);
        assert!(!shown::<TopBar>(&mut app, "mode").0);
        press::<Corner>(&mut app, "mode");
        assert!(shown::<TopBar>(&mut app, "mode").0);
        assert!(!shown::<Corner>(&mut app, "corner").0);
        press::<TopBar>(&mut app, "mode");
        assert!(!shown::<TopBar>(&mut app, "mode").0);
        assert!(shown::<Corner>(&mut app, "corner").0);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn f11_turns_fullscreen_on_and_off_unless_its_a_shortcut() {
        let mut app = exploring(true);
        let fullscreen = |app: &mut App| {
            app.update();
            let mut windows = app.world_mut().query::<&Window>();
            is_fullscreen(windows.single(app.world()).unwrap())
        };
        tap(&mut app, KeyCode::F11);
        assert!(fullscreen(&mut app));
        tap(&mut app, KeyCode::F11);
        assert!(!fullscreen(&mut app));
        hold_key(&mut app, KeyCode::ControlLeft);
        tap(&mut app, KeyCode::F11);
        assert!(!fullscreen(&mut app));
    }
}
