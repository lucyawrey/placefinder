use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};
use place::Text;
use ui::{Drawn, Element, Tree, UiRoot};

use crate::added_portals::Opened;
use crate::loading::Loading;
use crate::mouse_capture::Capture;
use crate::nav::{Nav, change, find, read};
use crate::places::{Arrived, Status};
use crate::recents::Shelves;
use crate::restart::SwitchVr;
use crate::settings::{ChatOn, EnterOpens};
use crate::sheets::{OpenSheet, dim};
use crate::theme::green_islands;
use crate::top_bar::{self, BOTTOM, Over, Pieces};
use crate::window_mode::{
    self, IsImmersive, fullscreen_icon, fullscreen_text, is_fullscreen, show_on,
};

/// The menu that Escape opens over the dimmed Place in immersive mode, drawn by the UI system
/// from `menu.cml`.
pub struct MenuPlugin;

impl Plugin for MenuPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<CloseMenu>()
            .add_message::<Capture>()
            .init_resource::<MenuOpen>()
            .init_resource::<BelowMenu>()
            .init_resource::<ChatOn>()
            .init_resource::<Loading>()
            .add_systems(Startup, spawn)
            .add_systems(
                Update,
                (keep, show, lift::<Menu>).chain().after(window_mode::act),
            );
    }
}

/// A sheet opened from the menu covers it, and goes back to it.
#[derive(Resource, Default)]
pub struct MenuOpen(pub bool);

/// Whether something shows at the window's bottom, below the menu.
#[derive(Resource, Default, PartialEq)]
pub struct BelowMenu(pub bool);

/// Asks to go from the menu back to the Place.
#[derive(Message)]
pub struct CloseMenu;

#[derive(Component)]
pub struct Menu;

/// The address's piece at its widest, and the least that's beside it, in logical pixels.
const ADDRESS: f32 = 652.0;
const BESIDE_ADDRESS: f32 = 170.0;
/// The buttons in the row at the bottom, and what's around all of them and between two, in logical
/// pixels.
const BUTTONS: [&str; 8] = [
    "back_to_place",
    "settings",
    "chat",
    "portals",
    "mode",
    "switch_vr",
    "fullscreen",
    "quit",
];
const AROUND_BUTTONS: f32 = 18.0;
const BETWEEN_BUTTONS: f32 = 4.0;
/// A Place's card, in logical pixels.
const CARD: f32 = 104.0;
/// What's beside the address in its piece, and around the shelves in theirs, in logical pixels.
const BESIDE_IN_PIECE: f32 = 132.0;
const AROUND_SHELVES: f32 = 34.0;
/// The least height of a window with room for both shelves, and for one, in logical pixels.
const ROOM_FOR_SHELVES: f32 = 600.0;
const ROOM_FOR_SHELF: f32 = 430.0;
/// The room the buttons at the top right take from the window's right edge, in logical pixels,
/// without those for the chat and VR.
const TOP_RIGHT: f32 = 260.0;

fn spawn(mut commands: Commands) {
    let mut tree = read("menu.cml", include_str!("menu.cml"));
    let nav = Nav::add(&mut tree, "menu_cards", CARD, true, false, 50);
    fill(
        &mut tree,
        &[
            ("back_to_place", Text::back_to_place),
            ("settings", Text::settings),
            ("chat", Text::chat),
            ("portals", Text::menu_portal_mode),
            ("mode", Text::browser_mode),
            ("quit", Text::quit),
        ],
    );
    let pieces = [
        "nav",
        "suggestions",
        "recents",
        "failed",
        "choices",
        "menu_cards",
        "menu_row",
    ];
    let pieces = Pieces(pieces.map(|id| find(&tree, id)).into());
    commands.spawn((
        Name::new("Menu"),
        Node {
            position_type: PositionType::Absolute,
            width: percent(100),
            height: percent(100),
            display: Display::None,
            ..default()
        },
        // Over the page.
        GlobalZIndex(1),
        UiRoot {
            tree,
            theme: green_islands(),
            assets: String::new(),
            tab_group: 0,
            see_through: true,
        },
        Menu,
        nav,
        pieces,
    ));
}

/// Sets the words under a menu's buttons, and the looks of an address that's on a piece.
pub fn fill(tree: &mut Tree, buttons: &[(&str, Text)]) {
    for (id, text) in buttons {
        let id = find(tree, &format!("{id}_text"));
        tree.update(id, |e| e.text = text.get().into());
    }
    let address = find(tree, "middle");
    tree.update(address, |e| {
        e.background = Some(ui::Color::Background);
        e.shadow = false;
    });
}

/// Opens the menu with Escape, and closes it with Escape, a click beside its pieces, or once the
/// player got where they asked to go. In a Place that captures the mouse, it's open whenever the mouse is free.
pub fn keep(
    immersive: IsImmersive,
    sheet: Res<OpenSheet>,
    status: Res<Status>,
    loading: Res<Loading>,
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    over: Over,
    nav: Single<&Nav, With<Menu>>,
    opened: Query<(), Added<Opened>>,
    mut asked: MessageReader<CloseMenu>,
    mut arrived: MessageReader<Arrived>,
    mut arriving: Local<bool>,
    mut focus: ResMut<InputFocus>,
    mut menu: ResMut<MenuOpen>,
    window: Single<(&Window, &CursorOptions), With<PrimaryWindow>>,
    mut capture: MessageWriter<Capture>,
) {
    let mut close = asked.read().count() > 0 || !opened.is_empty();
    *arriving |= arrived.read().count() > 0;
    if *arriving && !loading.0 {
        *arriving = false;
        close = true;
    }
    if !immersive.on() {
        if menu.0 {
            menu.0 = false;
        }
        return;
    }
    let (window, cursor) = *window;
    let clicked = mouse.just_pressed(MouseButton::Left)
        && !sheet.any()
        && !nav.was_open
        && (window.cursor_position()).is_some_and(|at| over.scene(window, at));
    let escaped = keys.just_pressed(KeyCode::Escape) && !sheet.any();
    if menu.0 && (close || escaped || clicked) {
        menu.0 = false;
        focus.clear();
    } else if escaped || (status.is_changed() && status.error.is_some() && status.current.is_none())
    {
        menu.0 = true;
        focus.clear();
    }
    let free = cursor.grab_mode == CursorGrabMode::None;
    if status.captures_mouse() && free && !menu.0 && !sheet.any() {
        match window.focused {
            true => _ = capture.write(Capture),
            false => menu.0 = true,
        }
    }
}

fn show(
    screen: Single<(&mut UiRoot, &mut Node, &mut BackgroundColor, &mut Shelves), With<Menu>>,
    menu: Res<MenuOpen>,
    sheet: Res<OpenSheet>,
    switch_vr: SwitchVr,
    chat_on: Res<ChatOn>,
    enter: Res<EnterOpens>,
    below: Res<BelowMenu>,
    window: Single<&Window, With<PrimaryWindow>>,
) {
    let (mut ui, mut node, mut background, mut shelves) = screen.into_inner();
    let display = match menu.0 && !sheet.any() {
        true => Display::Flex,
        false => Display::None,
    };
    if node.display != display {
        node.display = display;
        background.0 = dim();
    }
    let fullscreen = is_fullscreen(&window);
    let tree = &mut ui.tree;
    let mut set = |id: &str, to: &dyn Fn(&mut Element)| {
        let id = find(tree, id);
        change(tree, id, to);
    };
    let address = (window.width() - BESIDE_ADDRESS).clamp(0.0, ADDRESS);
    let width = address + BESIDE_IN_PIECE;
    let more = usize::from(switch_vr.shows()) + usize::from(chat_on.0);
    let top_right = TOP_RIGHT + more as f32 * top_bar::BUTTON;
    let under_buttons = window.width() < width + 2.0 * top_right;
    let beside = under_buttons || below.0;
    let height = window.height() - if beside { 2.0 * BOTTOM } else { 0.0 };
    set("menu_cards", &|e| {
        e.width = Some(ui::Length::Px(width));
        e.hidden = height < ROOM_FOR_SHELF;
    });
    shelves.room = width - AROUND_SHELVES;
    shelves.low = height < ROOM_FOR_SHELVES;
    set("middle", &|e| e.width = Some(ui::Length::Px(address)));
    set("menu_row", &|e| e.width = Some(ui::Length::Px(width)));
    let shows = |id| match id {
        "chat" => cfg!(feature = "agent-chat") && chat_on.0,
        "switch_vr" => switch_vr.shows(),
        "fullscreen" => !cfg!(target_os = "macos"),
        _ => true,
    };
    let count = BUTTONS.into_iter().filter(|id| shows(id)).count() as f32;
    let button = (width - AROUND_BUTTONS + BETWEEN_BUTTONS) / count - BETWEEN_BUTTONS;
    for id in BUTTONS {
        set(id, &|e| {
            e.width = Some(ui::Length::Px(button.max(0.0)));
            e.hidden = !shows(id);
        });
    }
    set("switch_vr_icon", &|e| e.icon = Some(switch_vr.icon()));
    set("switch_vr_text", &|e| {
        let text = match switch_vr.leaves() {
            true => Text::menu_leave_vr,
            false => Text::menu_enter_vr,
        };
        e.text = text.get().into();
    });
    set("fullscreen_icon", &|e| {
        e.icon = Some(fullscreen_icon(fullscreen));
    });
    set("fullscreen_text", &|e| {
        e.text = fullscreen_text(fullscreen).get().into();
    });
    show_on(tree, "portals", enter.0);
}

/// Draws what the address drops down over the shelves below it, and the menu of a Place on them
/// over both.
pub fn lift<T: Component>(
    menu: Single<(&UiRoot, &Drawn), With<T>>,
    mut lifted: Local<bool>,
    mut commands: Commands,
) {
    if *lifted {
        return;
    }
    let (ui, drawn) = *menu;
    for (id, layer) in [("nav", 1), ("choices", 2)] {
        if let Some(entity) = drawn.entity(find(&ui.tree, id)) {
            commands.entity(entity).insert(ZIndex(layer));
            *lifted = true;
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use bevy::input::ButtonState;
    use bevy::input::keyboard::Key;
    use bevy::input::mouse::MouseButtonInput;
    use bevy::input_focus::FocusCause;
    use bevy::window::{WindowEvent, WindowResized};

    use super::*;
    use crate::added_portals::AddedPortalsPlugin;
    use crate::frame::FramePlugin;
    use crate::headset::Connected;
    use crate::history::HistoryPlugin;
    use crate::keybinds::{Action, Keybind, Keybinds};
    use crate::mouse_capture::MouseCapturePlugin;
    use crate::places::Travel;
    use crate::places::tests::{
        add_walking, app_with, example, press_and_release, run_until_loaded, travel,
    };
    use crate::settings::Immersive;
    use crate::sheets::{Sheet, SheetsPlugin};
    use crate::top_bar::TopBarPlugin;

    /// An app in a Place that captures the mouse, with it captured.
    pub(crate) fn exploring(immersive: bool) -> App {
        exploring_with(immersive, |_| {})
    }

    pub(crate) fn exploring_with(immersive: bool, setup: impl FnOnce(&mut App)) -> App {
        let mut app = app_with(|app| {
            add_walking(app);
            app.insert_resource(Immersive(immersive)).add_plugins((
                AddedPortalsPlugin,
                HistoryPlugin,
                TopBarPlugin,
                SheetsPlugin,
                FramePlugin,
                MouseCapturePlugin,
            ));
            setup(app);
        });
        travel(&mut app, &example(""));
        app.update();
        app.world_mut().write_message(Capture);
        app.update();
        assert_eq!(state(&mut app), (true, false, false));
        app
    }

    /// Whether the mouse is captured, the menu is open and a sheet is.
    fn state(app: &mut App) -> (bool, bool, bool) {
        let mut cursors = app.world_mut().query::<&CursorOptions>();
        let grab = cursors.single(app.world()).unwrap().grab_mode;
        let world = app.world();
        (
            grab != CursorGrabMode::None,
            world.resource::<MenuOpen>().0,
            world.resource::<OpenSheet>().any(),
        )
    }

    pub(crate) fn escape(app: &mut App) {
        // Text inputs see it by its name.
        press_and_release(app, KeyCode::Escape, Key::Escape);
        app.update();
    }

    #[test]
    fn escape_opens_the_menu_in_immersive_mode_and_goes_back_to_the_place() {
        let mut app = exploring(true);
        escape(&mut app);
        assert_eq!(state(&mut app), (false, true, false));
        for sheet in [Sheet::Settings, Sheet::Bookmarks] {
            app.world_mut().resource_mut::<OpenSheet>().0 = Some(sheet);
            app.update();
            escape(&mut app);
            assert_eq!(state(&mut app), (false, true, false), "back from {sheet:?}");
        }
        escape(&mut app);
        assert_eq!(state(&mut app), (true, false, false));

        let mut app = exploring(false);
        escape(&mut app);
        assert_eq!(state(&mut app), (false, false, false));
    }

    #[test]
    fn the_menu_stays_open_until_a_place_loads() {
        let mut app = exploring(true);
        escape(&mut app);
        travel(&mut app, &example("nowhere"));
        app.update();
        assert_eq!(state(&mut app), (false, true, false));
        let there = example("meadow");
        app.world_mut().write_message(Travel::to(there.clone()));
        run_until_loaded(&mut app, &there);
        (0..3).for_each(|_| app.update());
        assert_eq!(state(&mut app), (true, false, false));
    }

    #[test]
    fn escape_while_typing_an_address_keeps_the_menu_open() {
        let mut app = exploring(true);
        escape(&mut app);
        let mut menus = (app.world_mut()).query_filtered::<(&UiRoot, &Drawn), With<Menu>>();
        let (ui, drawn) = menus.single(app.world()).unwrap();
        let address = drawn.entity(find(&ui.tree, "address")).unwrap();
        let mut focus = app.world_mut().resource_mut::<InputFocus>();
        focus.set(address, FocusCause::Navigated);
        app.update();
        escape(&mut app);
        assert_eq!(app.world().resource::<InputFocus>().get(), None);
        assert_eq!(state(&mut app), (false, true, false));
    }

    #[test]
    fn a_click_beside_the_menu_closes_it_but_first_ends_typing() {
        let mut app = exploring(true);
        escape(&mut app);
        let click = |app: &mut App, at: Vec2| {
            let mut windows = app.world_mut().query::<&mut Window>();
            let mut window = windows.single_mut(app.world_mut()).unwrap();
            window.set_cursor_position(Some(at));
            for state in [ButtonState::Pressed, ButtonState::Released] {
                app.world_mut().write_message(MouseButtonInput {
                    button: MouseButton::Left,
                    state,
                    window: Entity::PLACEHOLDER,
                });
                app.update();
            }
        };
        let mut menus = (app.world_mut()).query_filtered::<(&UiRoot, &Drawn), With<Menu>>();
        let (ui, drawn) = menus.single(app.world()).unwrap();
        let [address, row] =
            ["address", "menu_row"].map(|id| drawn.entity(find(&ui.tree, id)).unwrap());
        let (node, transform) = (
            app.world().get::<ComputedNode>(row).unwrap(),
            app.world().get::<UiGlobalTransform>(row).unwrap(),
        );
        let on_row = transform.translation * node.inverse_scale_factor();
        click(&mut app, on_row);
        assert!(state(&mut app).1, "on its row");

        let beside = Vec2::new(20.0, 300.0);
        let mut focus = app.world_mut().resource_mut::<InputFocus>();
        focus.set(address, FocusCause::Navigated);
        app.update();
        click(&mut app, beside);
        assert!(state(&mut app).1, "while typing");
        app.world_mut().resource_mut::<InputFocus>().clear();
        app.update();
        click(&mut app, beside);
        assert_eq!(state(&mut app), (true, false, false));
    }

    /// Clicks an element of the menu, as the system reports it, and gives back what draws it.
    fn click_on(app: &mut App, id: &str) -> Entity {
        (0..2).for_each(|_| app.update());
        let mut menus = (app.world_mut()).query_filtered::<(&UiRoot, &Drawn), With<Menu>>();
        let (ui, drawn) = menus.single(app.world()).unwrap();
        let clicked = drawn.entity(find(&ui.tree, id)).unwrap();
        let (node, transform) = (
            app.world().get::<ComputedNode>(clicked).unwrap(),
            app.world().get::<UiGlobalTransform>(clicked).unwrap(),
        );
        let at = transform.translation * node.inverse_scale_factor();
        let mut windows = app.world_mut().query::<(Entity, &mut Window)>();
        let (window, mut shown) = windows.single_mut(app.world_mut()).unwrap();
        shown.set_cursor_position(Some(at));
        let moved = bevy::window::CursorMoved {
            window,
            position: at,
            delta: None,
        };
        app.world_mut().write_message(WindowEvent::from(moved));
        app.update();
        for state in [ButtonState::Pressed, ButtonState::Released] {
            let press = MouseButtonInput {
                button: MouseButton::Left,
                state,
                window,
            };
            app.world_mut().write_message(press);
            app.world_mut().write_message(WindowEvent::from(press));
            app.update();
        }
        app.update();
        clicked
    }

    #[test]
    fn a_click_on_the_shelves_reaches_them_and_not_the_place() {
        let mut app = exploring(true);
        escape(&mut app);
        click_on(&mut app, "all_bookmarks");
        assert!(app.world().resource::<OpenSheet>().is(Sheet::Bookmarks));
        assert!(app.world().resource::<MenuOpen>().0);
    }

    pub(crate) fn resize(app: &mut App, width: f32, height: f32) {
        let mut windows = app.world_mut().query::<(Entity, &mut Window)>();
        let (window, mut resized) = windows.single_mut(app.world_mut()).unwrap();
        resized.resolution.set(width, height);
        app.world_mut().write_message(WindowResized {
            window,
            width,
            height,
        });
    }

    #[test]
    fn both_shelves_show_at_the_windows_first_size_with_every_button_at_the_top_right() {
        let mut app = exploring(true);
        app.insert_resource(Connected(true));
        app.insert_resource(ChatOn(true));
        resize(&mut app, 1280.0, 720.0);
        escape(&mut app);
        let mut menus = app.world_mut().query_filtered::<&Shelves, With<Menu>>();
        assert!(!menus.single(app.world()).unwrap().low);
    }

    #[test]
    fn the_buttons_are_as_wide_as_the_places_whichever_show() {
        let mut app = exploring(true);
        escape(&mut app);
        for (width, vr, chat) in [
            (1280.0, true, true),
            (1280.0, false, true),
            (1280.0, false, false),
            (800.0, true, true),
        ] {
            app.insert_resource(Connected(vr));
            app.insert_resource(ChatOn(chat));
            resize(&mut app, width, 720.0);
            (0..2).for_each(|_| app.update());
            let mut menus = (app.world_mut()).query_filtered::<(&UiRoot, &Drawn), With<Menu>>();
            let (ui, drawn) = menus.single(app.world()).unwrap();
            let across = |id| {
                let entity = drawn.entity(find(&ui.tree, id)).unwrap();
                let node = app.world().get::<ComputedNode>(entity).unwrap();
                let at = app.world().get::<UiGlobalTransform>(entity).unwrap();
                let half = node.size().x / 2.0;
                (at.translation.x - half, at.translation.x + half)
            };
            let row = across("menu_row");
            assert_eq!(row, across("menu_cards"));
            let (first, last) = (across("back_to_place"), across("quit"));
            assert!((first.0 - row.0 - (row.1 - last.1)).abs() < 1.5);
            assert!(
                first.0 - row.0 < 12.0 && first.0 > row.0,
                "{width} {first:?} {row:?}"
            );
        }
    }

    #[test]
    fn portal_mode_switches_and_keeps_the_menu_open() {
        let mut app = exploring(true);
        escape(&mut app);
        let was = app.world().resource::<EnterOpens>().0;
        click_on(&mut app, "portals");
        assert_ne!(app.world().resource::<EnterOpens>().0, was);
        assert!(app.world().resource::<MenuOpen>().0);
    }

    #[test]
    fn a_click_on_the_address_reaches_it_level_with_the_window_buttons() {
        let mut app = exploring(true);
        resize(&mut app, 1280.0, ROOM_FOR_SHELF);
        escape(&mut app);
        let address = click_on(&mut app, "address");
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(address));
    }

    #[test]
    fn the_address_key_opens_the_menu_at_the_address_in_immersive_mode() {
        let mut app = exploring(true);
        let mut binds = app.world_mut().resource_mut::<Keybinds>();
        assert!(binds.set(Action::Address, 1, Keybind::read("G").unwrap()));
        crate::places::tests::tap(&mut app, KeyCode::KeyG);
        app.update();
        assert!(app.world().resource::<MenuOpen>().0);
        let mut menus = (app.world_mut()).query_filtered::<(&UiRoot, &Drawn), With<Menu>>();
        let (ui, drawn) = menus.single(app.world()).unwrap();
        let address = drawn.entity(find(&ui.tree, "address"));
        assert_eq!(app.world().resource::<InputFocus>().get(), address);
        let mut cursors = app.world_mut().query::<&CursorOptions>();
        let cursor = cursors.single(app.world()).unwrap();
        assert_eq!(cursor.grab_mode, CursorGrabMode::None);
    }

    #[test]
    fn leaving_the_window_frees_the_mouse_and_opens_the_menu_in_immersive_mode() {
        for immersive in [true, false] {
            let mut app = exploring(immersive);
            let mut windows = app.world_mut().query::<&mut Window>();
            windows.single_mut(app.world_mut()).unwrap().focused = false;
            (0..2).for_each(|_| app.update());
            assert_eq!(state(&mut app), (false, immersive, false));
        }
    }
}
