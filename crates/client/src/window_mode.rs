use bevy::ecs::system::SystemParam;
use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow, WindowMode};
use bevy_mod_xr::session::{XrState, session_running};
use place::Text;
use ui::{Element, Event, EventKind, IconName, Tree, UiRoot};

use crate::frame::{Fullscreen, Lights, Maximize};
use crate::menu::{CloseMenu, MenuOpen, MenuPlugin};
use crate::nav::{self, change, find, read, set_tooltips};
use crate::places::Arrived;
use crate::player::{Mode, Player};
use crate::settings::{FullWindow, Saving};
use crate::settings_screen::SettingsOpen;
use crate::theme::green_islands;
use crate::top_bar::Pieces;

/// Full window mode, which hides the top bar so only the Place shows, and the buttons for the
/// window that the app's pieces share. While the mouse is free, a small piece in the corner has
/// the ways out.
pub struct WindowModePlugin;

impl Plugin for WindowModePlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<Maximize>()
            .add_message::<Fullscreen>()
            .add_message::<AppExit>()
            .init_resource::<FullWindow>()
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

/// Whether the window is in full window mode now. In a headset it never is, since the app's UI is
/// on the panel.
#[derive(SystemParam)]
pub struct Full<'w> {
    full: Res<'w, FullWindow>,
    headset: Option<Res<'w, XrState>>,
}

impl Full<'_> {
    pub fn on(&self) -> bool {
        self.full.0 && !session_running(self.headset.as_ref().map(Res::clone))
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
/// From the window's edges to the hint, and its height, in logical pixels.
const HINT_SPACE: f32 = 56.0;

fn spawn(mut commands: Commands) {
    let mut tree = read("corner.cml", include_str!("corner.cml"));
    let buttons = Buttons::add(&mut tree);
    set_tooltips(
        &mut tree,
        &[("menu", Text::menu), ("mode", Text::top_bar_mode)],
    );
    let hint = find(&tree, "hint_text");
    tree.update(hint, |e| e.text = Text::menu_hint.get().into());
    if cfg!(target_os = "macos") {
        // Beside the system's own buttons.
        let all = tree.root();
        tree.update(all, |e| e.justify = Some(ui::Justify::Start));
    }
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
    mut full: ResMut<FullWindow>,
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
    if !cfg!(target_os = "macos") && keys.just_pressed(KeyCode::F11) {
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
                full.0 = !full.0;
                saving.flag("full_window", full.0);
                menu.0 = false;
                focus.clear();
            }
            "menu" => menu.0 = true,
            "back_to_place" => _ = close_menu.write(CloseMenu),
            "settings" => settings.0 = !settings.0,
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

/// Shows the corner's piece while the mouse is free. Over the menu and settings, which have
/// everything else, it's only the window's buttons.
fn show(
    corner: Single<(&mut UiRoot, &mut Node), With<Corner>>,
    full: Full,
    menu: Res<MenuOpen>,
    settings: Res<SettingsOpen>,
    cursor: Single<&CursorOptions, With<PrimaryWindow>>,
) {
    let (mut ui, mut node) = corner.into_inner();
    let display = match full.on() {
        true => Display::Flex,
        false => Display::None,
    };
    if node.display != display {
        node.display = display;
    }
    let free = cursor.grab_mode == CursorGrabMode::None;
    let screen = menu.0 || settings.0;
    let tree = &mut ui.tree;
    let mut set = |id: &str, to: &dyn Fn(&mut Element)| {
        let id = find(tree, id);
        change(tree, id, to);
    };
    set("corner", &|e| {
        e.hidden = !free || (screen && cfg!(target_os = "macos"));
    });
    set("ways", &|e| e.hidden = screen);
    set("fullscreen", &|e| e.hidden = screen);
}

/// Says for a moment that Escape opens the menu, once the player looks around in a Place they just
/// arrived in, or in the mode they just turned on.
fn hint(
    mut corner: Single<&mut UiRoot, With<Corner>>,
    full: Full,
    mode: Res<FullWindow>,
    time: Res<Time<Real>>,
    mut arrived: MessageReader<Arrived>,
    window: Single<(&Window, &CursorOptions), With<PrimaryWindow>>,
    mut left: Local<f32>,
) {
    let (window, cursor) = *window;
    if arrived.read().count() > 0 || mode.is_changed() {
        *left = HINT;
    }
    let shown = full.on() && cursor.grab_mode != CursorGrabMode::None && *left > 0.0;
    if shown {
        *left -= time.delta_secs();
    }
    let hint = find(&corner.tree, "hint");
    change(&mut corner.tree, hint, |e| {
        e.hidden = !shown;
        e.top = Some(ui::Length::Px(window.height() - HINT_SPACE));
    });
}
