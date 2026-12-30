use bevy::ecs::system::SystemParam;
use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::window::{PrimaryWindow, WindowMode};
use bevy_mod_xr::session::{XrState, session_running};
use place::Text;
use ui::{Color as Token, Element, Event, EventKind, IconName, Tree, UiRoot};

use crate::frame::{Fullscreen, Lights, Maximize};
use crate::menu::{CloseMenu, MenuOpen, MenuPlugin};
use crate::nav::{self, change, find, read, set_tooltips};
use crate::places::Status;
use crate::player::{Mode, Player};
use crate::restart::SwitchVr;
use crate::settings::{EnterOpens, Immersive, Saving};
use crate::sheets::{OpenSheet, Sheet};
use crate::theme::green_islands;
use crate::toasts::ToastsPlugin;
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
            .init_resource::<EnterOpens>()
            .init_resource::<Lights>()
            .init_resource::<Saving>()
            .init_resource::<OpenSheet>()
            .add_plugins((MenuPlugin, ToastsPlugin))
            .add_systems(Startup, spawn)
            .add_systems(
                Update,
                (act.after(nav::act), (show_buttons, show).after(act)),
            );
    }
}

/// Whether the window is in immersive mode now. In a headset it never is, since the app's UI is
/// on the panel.
#[derive(SystemParam)]
pub struct IsImmersive<'w> {
    immersive: Res<'w, Immersive>,
    headset: Option<Res<'w, XrState>>,
}

impl IsImmersive<'_> {
    pub fn on(&self) -> bool {
        self.immersive.0 && !self.in_headset()
    }

    pub fn in_headset(&self) -> bool {
        session_running(self.headset.as_ref().map(Res::clone))
    }
}

/// On a root with the buttons from `app_buttons.cml` and `window_buttons.cml`.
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
                ("chat", Text::chat),
                ("portals", Text::portals_or_go),
                ("settings", Text::settings),
            ],
        );
        for id in ["chat", "chat_dot"] {
            let id = find(tree, id);
            tree.update(id, |e| e.hidden = !cfg!(feature = "agent-chat"));
        }
        let buttons = find(tree, "window_buttons");
        tree.update(buttons, |e| e.hidden = cfg!(target_os = "macos"));
        Buttons
    }
}

#[derive(Component)]
pub struct Corner;

fn spawn(mut commands: Commands) {
    let mut tree = read("corner.cml", include_str!("corner.cml"));
    let buttons = Buttons::add(&mut tree);
    set_tooltips(&mut tree, &[("menu", Text::menu)]);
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
    mut immersive: ResMut<Immersive>,
    mut enter: ResMut<EnterOpens>,
    mut menu: ResMut<MenuOpen>,
    mut sheet: ResMut<OpenSheet>,
    mut saving: ResMut<Saving>,
    mut focus: ResMut<InputFocus>,
    mut player: Option<Single<&mut Player>>,
    mut window: Option<Single<&mut Window, With<PrimaryWindow>>>,
    mut maximize: MessageWriter<Maximize>,
    mut fullscreen: MessageWriter<Fullscreen>,
    mut close_menu: MessageWriter<CloseMenu>,
    mut exit: MessageWriter<AppExit>,
) {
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
            "fly" => {
                if let Some(player) = &mut player {
                    let on = player.mode() == Mode::Walking;
                    player.fly(on);
                }
            }
            "noclip" => {
                if let Some(player) = &mut player {
                    let on = player.mode() != Mode::Noclip;
                    player.noclip(on);
                }
            }
            "mode" => {
                let on = !immersive.0;
                immersive.turn(on, &mut saving);
                menu.0 = false;
                focus.clear();
            }
            "menu" => menu.0 = true,
            "back_to_place" => _ = close_menu.write(CloseMenu),
            "settings" => sheet.toggle(Sheet::Settings),
            "all_bookmarks" => {
                sheet.0 = Some(Sheet::Bookmarks);
                focus.clear();
            }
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
    mut roots: Query<(&mut UiRoot, Has<Corner>), With<Buttons>>,
    lights: Res<Lights>,
    immersive: IsImmersive,
    switch_vr: SwitchVr,
    menu: Res<MenuOpen>,
    sheet: Res<OpenSheet>,
    enter: Res<EnterOpens>,
    window: Single<&Window, With<PrimaryWindow>>,
) {
    let fullscreen = is_fullscreen(&window);
    for (mut ui, corner) in &mut roots {
        // In a Place that leaves the mouse free, the corner has only the ways out.
        let all = !corner || menu.0 || sheet.any();
        let tree = &mut ui.tree;
        let mut set = |id: &str, to: &dyn Fn(&mut Element)| {
            let id = find(tree, id);
            change(tree, id, to);
        };
        for id in ["portals", "settings"] {
            set(id, &|e| e.hidden = !all);
        }
        set("mode", &|e| {
            let text = match corner {
                true => Text::browser_mode,
                false => Text::immersive_mode,
            };
            e.tooltip = text.get().into();
            // The window is always in browser mode in VR.
            e.hidden = immersive.in_headset();
        });
        set("mode_icon", &|e| {
            e.icon = Some(match corner {
                true => IconName::SquareChevronDown,
                false => IconName::SquareChevronUp,
            });
        });
        set("switch_vr", &|e| {
            let text = match switch_vr.leaves() {
                true => Text::restart_on_desktop,
                false => Text::restart_in_vr,
            };
            e.tooltip = text.get().into();
            e.hidden = !all || !switch_vr.shows();
        });
        set("switch_vr_icon", &|e| e.icon = Some(switch_vr.icon()));
        set("window_buttons_space", &|e| e.hidden = !lights.0);
        set("fullscreen", &|e| {
            e.tooltip = fullscreen_text(fullscreen).get().into();
        });
        set("fullscreen_icon", &|e| {
            e.icon = Some(fullscreen_icon(fullscreen));
        });
        show_on(tree, "settings", sheet.is(Sheet::Settings));
        show_on(tree, "portals", enter.0);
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

/// Shows the corner's piece in a Place that leaves the mouse free, and over the menu and sheets,
/// where it has what the top bar's right end does.
fn show(
    corner: Single<(&mut UiRoot, &mut Node), With<Corner>>,
    immersive: IsImmersive,
    menu: Res<MenuOpen>,
    sheet: Res<OpenSheet>,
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
    let screen = menu.0 || sheet.any();
    let tree = &mut ui.tree;
    let mut set = |id: &str, to: &dyn Fn(&mut Element)| {
        let id = find(tree, id);
        change(tree, id, to);
    };
    set("corner", &|e| {
        e.hidden = !screen && status.captures_mouse();
    });
    set("menu", &|e| e.hidden = screen);
    // Beside the system's own buttons on macOS, unless it's in the top bar's place.
    let beside_lights = cfg!(target_os = "macos") && !screen;
    set("lights_room", &|e| e.hidden = !beside_lights);
    let justify = match beside_lights && !status.captures_mouse() {
        true => JustifyContent::Start,
        false => JustifyContent::End,
    };
    if node.justify_content != justify {
        node.justify_content = justify;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::headset::Connected;
    use crate::menu::tests::{escape, exploring};
    use crate::places::tests::{example, travel};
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
    fn the_top_right_has_the_same_buttons_in_both_modes() {
        let mut app = exploring(true);
        app.insert_resource(Connected(true));
        escape(&mut app);
        app.update();
        for id in ["settings", "chat", "portals", "mode", "switch_vr"] {
            let in_bar = shown::<TopBar>(&mut app, id).1;
            assert_eq!(shown::<Corner>(&mut app, id).1, in_bar, "{id}");
            assert!(in_bar || id == "chat", "{id}");
        }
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
        use crate::places::tests::{hold_key, tap};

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
