use bevy::input_focus::InputFocus;
use bevy::picking::PickingSystems;
use bevy::picking::events::pointer_events;
use bevy::picking::hover::{update_interactions, update_is_hovered};
use bevy::picking::pointer::PointerInput;
use bevy::prelude::*;
use bevy::ui::IsDefaultUiCamera;
use place::Text;
use ui::{Color as Token, Event, EventKind, Length, UiRoot};

use crate::added_portals::Opened;
use crate::choices::Choices;
use crate::history::History;
use crate::keyboard::{self, KeyboardPlugin};
use crate::menu::{fill, lift};
use crate::nav::{Nav, change, find, read};
use crate::panels::{self, MENU_SCALE, Panel};
use crate::places::{Status, Travel};
use crate::player::{Eye, Mode, Player};
use crate::recents::{Frames, Here};
use crate::settings::{ChatOn, EnterOpens, VrPreview};
use crate::sheets::{OpenSheet, Sheet};
use crate::theme::green_islands;
use crate::top_bar::{Pieces, lower};
use crate::vr_toasts::VrToastsPlugin;
use crate::window_mode::{self, IsImmersive, show_on};

/// The app's UI while a headset is in use: the menu on the panel in front of the player, and the
/// flat screen the window has unless it shows the headset's view.
pub struct VrUiPlugin;

impl Plugin for VrUiPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins((VrToastsPlugin, KeyboardPlugin))
            .add_message::<GoBack>()
            .add_systems(
                Startup,
                (panels::spawn, spawn_menu, spawn_screen, spawn_camera).chain(),
            )
            .add_systems(
                PreUpdate,
                (
                    panels::lend_mouse
                        .after(update_interactions)
                        .before(update_is_hovered),
                    panels::give_back_mouse
                        .after(update_is_hovered)
                        .before(pointer_events),
                )
                    .in_set(PickingSystems::Hover),
            )
            .add_systems(
                Update,
                (
                    go_back,
                    keyboard::press,
                    keyboard::show,
                    act,
                    show_menu,
                    show_pages,
                    show_screen,
                    lift::<PanelMenu>,
                    panels::show,
                )
                    .chain()
                    .after(window_mode::act),
            );
    }
}

/// Closes what's open on the panel, one thing at a time, or goes to the last Place.
#[derive(Message)]
pub struct GoBack;

/// The menu on the headset's panel, drawn by the UI system from `panel_menu.cml`.
#[derive(Component)]
pub struct PanelMenu;

/// What the window shows in place of the headset's view, drawn from `vr_screen.cml`.
#[derive(Component)]
pub struct VrScreen;

/// Draws the window's UI while the player's own camera is off.
#[derive(Component)]
struct ScreenCamera;

/// The width of a Place's card, in logical pixels.
const CARD: f32 = 104.0;
const HERE: f32 = 231.0;
/// The address's width, in logical pixels.
const ADDRESS: f32 = 480.0;
/// How much wider its row is.
const BESIDE_ADDRESS: f32 = 116.0;

fn spawn_menu(panel: Res<Panel>, mut commands: Commands) {
    let mut tree = read("panel_menu.cml", include_str!("panel_menu.cml"));
    let mut nav = Nav::add(&mut tree, "menu_cards", CARD, true, false, 50);
    nav.2.room = ADDRESS + BESIDE_ADDRESS;
    fill(
        &mut tree,
        &[
            ("back_to_place", Text::back_to_place),
            ("settings", Text::settings),
            ("chat", Text::chat),
            ("portals", Text::portals_or_go),
            ("quit", Text::quit),
        ],
    );
    let address = find(&tree, "middle");
    tree.update(address, |e| e.width = Some(Length::Px(ADDRESS)));
    lower(&mut tree, MENU_SCALE);
    commands.spawn((
        Name::new("Panel menu"),
        screen_node(),
        UiRoot {
            tree,
            theme: green_islands(),
            assets: String::new(),
            tab_group: 0,
            see_through: true,
        },
        UiTargetCamera(panel.surface.camera),
        PanelMenu,
        nav,
        Pieces(Vec::new()),
    ));
}

fn spawn_screen(mut commands: Commands) {
    let mut tree = read("vr_screen.cml", include_str!("vr_screen.cml"));
    let here = Here::add(&mut tree, "here", HERE);
    for (id, text) in [
        ("headset", Text::headset_connected),
        ("recenter_text", Text::recenter),
    ] {
        let id = find(&tree, id);
        tree.update(id, |e| e.text = text.get().into());
    }
    commands.spawn((
        Name::new("VR screen"),
        screen_node(),
        UiRoot {
            tree,
            theme: green_islands(),
            assets: String::new(),
            tab_group: 0,
            see_through: false,
        },
        VrScreen,
        here,
        Frames::default(),
        Pieces(Vec::new()),
    ));
}

fn screen_node() -> Node {
    Node {
        position_type: PositionType::Absolute,
        width: percent(100),
        height: percent(100),
        display: Display::None,
        ..default()
    }
}

fn spawn_camera(mut commands: Commands) {
    commands.spawn((
        ScreenCamera,
        Camera2d,
        Camera {
            // Under the player's, so the UI is on that one unless it's off.
            order: -1000,
            is_active: false,
            ..default()
        },
    ));
}

/// Does what the panel's own buttons ask for, besides what `window_mode` does for every root, and
/// closes the panel once a portal opens.
fn act(
    mut events: MessageReader<Event>,
    menu: Single<(Entity, &UiRoot), With<PanelMenu>>,
    opened: Query<(), Added<Opened>>,
    status: Res<Status>,
    mut panel: ResMut<Panel>,
    mut sheet: ResMut<OpenSheet>,
    mut last_sheet: Local<Option<Sheet>>,
    mut pointer: MessageWriter<PointerInput>,
) {
    let (root, ui) = *menu;
    if sheet.0 != *last_sheet {
        // Asked for in the window, as what's asked for below is already in `last_sheet`.
        panel.sheet = false;
    }
    let mut back = !opened.is_empty();
    for event in events.read().filter(|e| e.root == root) {
        if event.kind != EventKind::Activate {
            continue;
        }
        match ui.tree.element(event.element).id.as_str() {
            "back_to_place" => back = true,
            "settings" => {
                sheet.0 = Some(Sheet::Settings);
                panel.sheet = true;
            }
            "chat" => {
                sheet.0 = Some(Sheet::Chat);
                panel.sheet = true;
            }
            "all_bookmarks" => {
                sheet.0 = Some(Sheet::Bookmarks);
                panel.sheet = true;
            }
            _ => {}
        }
    }
    if back && panel.open {
        leave_menu(&mut panel, &status, &mut pointer);
    }
    if panel.sheet && (!panel.open || panel.page) {
        sheet.0 = None;
    }
    if panel.sheet && !sheet.any() {
        panel.sheet = false;
    }
    *last_sheet = sheet.0;
}

fn leave_menu(panel: &mut Panel, status: &Status, pointer: &mut MessageWriter<PointerInput>) {
    match has_page(status) {
        true => panel.turn_to(true, pointer),
        false => panel.close(pointer),
    }
}

fn go_back(
    mut asked: MessageReader<GoBack>,
    choices: Query<&Choices, With<UiTargetCamera>>,
    status: Res<Status>,
    history: Res<History>,
    mut panel: ResMut<Panel>,
    mut sheet: ResMut<OpenSheet>,
    mut focus: ResMut<InputFocus>,
    mut pointer: MessageWriter<PointerInput>,
    mut travel: MessageWriter<Travel>,
) {
    if asked.read().count() == 0 {
        return;
    }
    if panel.typing {
        focus.clear();
    } else if !panel.shows_menu() {
        let last = history.back().and_then(|at| Some((at, history.get(at)?)));
        travel.write_batch(last.map(|(at, entry)| Travel::step(&entry.address, at)));
    } else if choices.iter().any(|c| c.0.is_some()) {
        // A right-click menu closes once it has no focus.
        focus.clear();
    } else if panel.sheet {
        sheet.0 = None;
        focus.clear();
    } else {
        leave_menu(&mut panel, &status, &mut pointer);
    }
}

/// Whether the current Place is only a page, which the panel then shows.
pub fn has_page(status: &Status) -> bool {
    (status.current.as_ref()).is_some_and(|c| c.manifest.ui.is_some())
}

fn show_menu(
    menu: Single<(&mut UiRoot, &mut Node), With<PanelMenu>>,
    panel: Res<Panel>,
    enter: Res<EnterOpens>,
    chat_on: Res<ChatOn>,
    player: Option<Single<&Player>>,
    status: Res<Status>,
) {
    let (mut ui, mut node) = menu.into_inner();
    set_display(&mut node, panel.shows_menu() && !panel.sheet);
    show_on(&mut ui.tree, "portals", enter.0);
    let has_chat = cfg!(feature = "agent-chat") && chat_on.0;
    // With the chat, the button for flying is right of the middle, and the one for noclip is below it.
    for id in ["chat", "beside_noclip"] {
        let id = find(&ui.tree, id);
        change(&mut ui.tree, id, |e| e.hidden = !has_chat);
    }
    let mode = player.map_or(Mode::Walking, |player| player.mode());
    show_on(&mut ui.tree, "fly", mode != Mode::Walking);
    show_on(&mut ui.tree, "noclip", mode == Mode::Noclip);
    let room = find(&ui.tree, "noclip_room");
    change(&mut ui.tree, room, |e| e.hidden = mode == Mode::Walking);
    let locked = (status.current.as_ref()).is_some_and(|c| c.manifest.movement.locked());
    let fly = find(&ui.tree, "fly");
    change(&mut ui.tree, fly, |e| {
        e.disabled = locked;
        e.color = locked.then_some(Token::Muted);
    });
}

/// A Place's page shares the panel with the menu.
fn show_pages(
    mut pages: Query<&mut Node, (With<UiRoot>, Without<Pieces>)>,
    panel: Res<Panel>,
    immersive: IsImmersive,
) {
    for mut page in &mut pages {
        set_display(&mut page, panel.page || !immersive.in_headset());
    }
}

/// Shows the flat screen in place of the headset's view, which then isn't drawn for the window.
fn show_screen(
    screen: Single<(&mut UiRoot, &mut Node, &Here, &mut Frames), With<VrScreen>>,
    immersive: IsImmersive,
    preview: Res<VrPreview>,
    status: Res<Status>,
    mut eye: Single<&mut Camera, (With<Eye>, Without<ScreenCamera>)>,
    camera: Single<(Entity, &mut Camera), With<ScreenCamera>>,
    mut commands: Commands,
) {
    let (mut ui, mut node, here, mut frames) = screen.into_inner();
    let flat = immersive.in_headset() && !preview.0;
    set_display(&mut node, flat);
    here.show(&mut ui.tree, &status, &mut frames);
    let (entity, mut camera) = camera.into_inner();
    if camera.is_active != flat {
        (camera.is_active, eye.is_active) = (flat, !flat);
        // Bevy draws the UI on the window's last camera otherwise, even one that's off.
        match flat {
            true => commands.entity(entity).insert(IsDefaultUiCamera),
            false => commands.entity(entity).remove::<IsDefaultUiCamera>(),
        };
    }
}

fn set_display(node: &mut Mut<Node>, on: bool) {
    let display = if on { Display::Flex } else { Display::None };
    if node.display != display {
        node.display = display;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use bevy::ecs::system::RunSystemOnce;
    use bevy::input::keyboard::KeyCode;
    use bevy::picking::hover::Hovered;
    use bevy::picking::pointer::PointerButton;
    use bevy::window::{CursorGrabMode, CursorOptions};
    use bevy_mod_xr::session::XrState;
    use ui::Drawn;

    use place::Lock;

    use super::*;
    use crate::bookmarks::Bookmarks;
    use crate::bookmarks_screen::BookmarksScreen;
    use crate::frame::FramePlugin;
    use crate::history::HistoryPlugin;
    use crate::mouse_capture::{Capture, MouseCapturePlugin};
    use crate::nav::To;
    use crate::panels::Target;
    use crate::places::tests::{
        add_walking, app_with, current, example, run_until_loaded, tap, travel,
    };
    use crate::reorder::Shown;
    use crate::settings::{Immersive, PanelSizes};
    use crate::settings_screen::SettingsScreen;
    use crate::sheets::SheetsPlugin;
    use crate::top_bar::{TopBar, TopBarPlugin};

    /// An app at the Place `name` with a headset in use, whose panel is open.
    pub(crate) fn in_headset(name: &str) -> App {
        in_headset_with(name, |_| {})
    }

    pub(crate) fn in_headset_with(name: &str, setup: impl FnOnce(&mut App)) -> App {
        let mut app = app_with(|app| {
            add_walking(app);
            app.insert_resource(XrState::Running)
                .init_resource::<PanelSizes>()
                .add_plugins((
                    HistoryPlugin,
                    TopBarPlugin,
                    SheetsPlugin,
                    FramePlugin,
                    MouseCapturePlugin,
                    VrUiPlugin,
                ))
                .add_systems(Update, panels::take_roots);
            setup(app);
        });
        travel(&mut app, &example(name));
        app.world_mut().resource_mut::<Panel>().open = true;
        app.update();
        app
    }

    fn shown<T: Component>(app: &mut App) -> bool {
        let mut nodes = app.world_mut().query_filtered::<&Node, With<T>>();
        nodes.single(app.world()).unwrap().display != Display::None
    }

    pub(crate) fn press<T: Component>(app: &mut App, id: &str) {
        let mut roots = app
            .world_mut()
            .query_filtered::<(Entity, &UiRoot), With<T>>();
        let (root, ui) = roots.single(app.world()).unwrap();
        let element = find(&ui.tree, id);
        app.world_mut().write_message(Event {
            root,
            element,
            kind: EventKind::Activate,
        });
        (0..3).for_each(|_| app.update());
    }

    fn on_panel<T: Component>(app: &mut App) -> bool {
        let mut roots = app
            .world_mut()
            .query_filtered::<Has<UiTargetCamera>, With<T>>();
        roots.single(app.world()).unwrap()
    }

    #[test]
    fn settings_open_where_they_were_asked_for() {
        let mut app = in_headset("");
        assert!(shown::<PanelMenu>(&mut app));
        press::<PanelMenu>(&mut app, "settings");
        assert!(app.world().resource::<OpenSheet>().any() && on_panel::<SettingsScreen>(&mut app));
        let mut screens = app
            .world_mut()
            .query_filtered::<&UiRoot, With<SettingsScreen>>();
        let tree = &screens.single(app.world()).unwrap().tree;
        assert!(
            !tree.element(find(tree, "vr")).hidden,
            "the VR page is first"
        );
        assert!(!shown::<PanelMenu>(&mut app));
        press::<SettingsScreen>(&mut app, "done");
        assert!(shown::<PanelMenu>(&mut app));

        press::<TopBar>(&mut app, "settings");
        assert!(app.world().resource::<OpenSheet>().any() && !on_panel::<SettingsScreen>(&mut app));
        assert!(shown::<PanelMenu>(&mut app));

        press::<TopBar>(&mut app, "settings");
        press::<PanelMenu>(&mut app, "all_bookmarks");
        assert!(on_panel::<BookmarksScreen>(&mut app));
        press::<TopBar>(&mut app, "settings");
        assert!(shown::<SettingsScreen>(&mut app) && !on_panel::<SettingsScreen>(&mut app));
        assert!(shown::<PanelMenu>(&mut app));
    }

    #[test]
    fn the_bookmarks_are_on_the_panel_without_recent_places() {
        let mut app = in_headset("");
        press::<PanelMenu>(&mut app, "bookmark");
        let mut menus = app
            .world_mut()
            .query_filtered::<(&UiRoot, &Drawn, &Frames), With<PanelMenu>>();
        let (ui, drawn, frames) = menus.single(app.world()).unwrap();
        assert_eq!(frames.0.len(), 1, "only the bookmark");
        let card = drawn.entity(frames.0[0].0).unwrap();
        let all = drawn.entity(find(&ui.tree, "all_bookmarks")).unwrap();
        for shown in [card, all] {
            assert!(!app.world().get::<ComputedNode>(shown).unwrap().is_empty());
        }

        press::<PanelMenu>(&mut app, "all_bookmarks");
        assert!(shown::<BookmarksScreen>(&mut app) && on_panel::<BookmarksScreen>(&mut app));
        press::<BookmarksScreen>(&mut app, "done");
        assert!(shown::<PanelMenu>(&mut app));
    }

    /// Points the laser at a pixel on the panel, with its trigger held or not.
    fn laser(app: &mut App, at: Vec2, press: bool) {
        app.world_mut()
            .run_system_once(
                move |mut panel: ResMut<Panel>, mut pointer: MessageWriter<PointerInput>| {
                    panel.point(1, Some((Target::Panel, at)), &mut pointer);
                    match press {
                        true => panel.press(1, PointerButton::Primary, &mut pointer),
                        false => panel.release(1, &mut pointer),
                    }
                },
            )
            .unwrap();
        (0..3).for_each(|_| app.update());
    }

    #[test]
    fn the_laser_hovers_and_presses_the_menus_buttons() {
        let mut app = in_headset("");
        let mut menus = app
            .world_mut()
            .query_filtered::<(&UiRoot, &Drawn), With<PanelMenu>>();
        let (ui, drawn) = menus.single(app.world()).unwrap();
        let button = drawn.entity(find(&ui.tree, "back_to_place")).unwrap();
        let at = app.world().get::<UiGlobalTransform>(button).unwrap();
        let at = at.translation;
        laser(&mut app, at, false);
        assert!(app.world().get::<Hovered>(button).unwrap().get());
        laser(&mut app, at, true);
        laser(&mut app, at, false);
        assert!(!app.world().resource::<Panel>().open);
    }

    #[test]
    fn the_laser_drags_a_bookmark_to_another_spot() {
        let mut app = in_headset("");
        let addresses = ["a", "b"].map(|name| {
            let address = place::Address::parse(&format!("place://a.com/{name}")).unwrap();
            let mut bookmarks = app.world_mut().resource_mut::<Bookmarks>();
            bookmarks.add(&address, name);
            address
        });
        (0..3).for_each(|_| app.update());
        let mut menus = app
            .world_mut()
            .query_filtered::<(&Drawn, &Shown), With<PanelMenu>>();
        let (drawn, shown) = menus.single(app.world()).unwrap();
        let [from, to] = [0, 1].map(|at| {
            let card = drawn.entity(shown.0[at].take).unwrap();
            (app.world().get::<UiGlobalTransform>(card).unwrap()).translation
        });
        let first = |app: &App| {
            app.world().resource::<Bookmarks>().list()[0]
                .address
                .clone()
        };
        assert_eq!(first(&app), addresses[1]);
        let hold = |app: &mut App| {
            laser(app, from, false);
            laser(app, from, true);
            laser(app, to, true);
        };
        hold(&mut app);
        let close = |mut panel: ResMut<Panel>, mut pointer: MessageWriter<PointerInput>| {
            panel.close(&mut pointer);
        };
        app.world_mut().run_system_once(close).unwrap();
        (0..3).for_each(|_| app.update());
        assert_eq!(first(&app), addresses[1], "closing the panel moves nothing");

        app.world_mut().resource_mut::<Panel>().open = true;
        (0..3).for_each(|_| app.update());
        hold(&mut app);
        laser(&mut app, to, false);
        assert_eq!(first(&app), addresses[0]);
        assert!(app.world().resource::<Panel>().open);
    }

    #[test]
    fn the_panels_way_back_closes_it_or_shows_the_page_of_a_place_thats_only_one() {
        let mut app = in_headset("");
        press::<PanelMenu>(&mut app, "back_to_place");
        assert!(!app.world().resource::<Panel>().open);

        let mut app = in_headset("ui-test");
        press::<PanelMenu>(&mut app, "back_to_place");
        let panel = app.world().resource::<Panel>();
        assert!(panel.open && panel.page);
        assert!(!shown::<PanelMenu>(&mut app));
    }

    #[test]
    fn the_menus_flying_button_turns_flying_on_and_off_except_where_movement_is_locked() {
        let mut app = in_headset("");
        let mode = |app: &mut App| {
            let mut players = app.world_mut().query::<&Player>();
            players.single(app.world()).unwrap().mode()
        };
        press::<PanelMenu>(&mut app, "fly");
        assert_eq!(mode(&mut app), Mode::Flying);
        press::<PanelMenu>(&mut app, "fly");
        assert_eq!(mode(&mut app), Mode::Walking);
        let mut status = app.world_mut().resource_mut::<Status>();
        status.current.as_mut().unwrap().manifest.movement.lock = Lock::Locked;
        app.update();
        let mut menus = app.world_mut().query_filtered::<&UiRoot, With<PanelMenu>>();
        let tree = &menus.single(app.world()).unwrap().tree;
        assert!(tree.element(find(tree, "fly")).disabled);
    }

    #[test]
    fn the_menu_has_noclip_below_it_while_flying_and_its_flying_button_stays_put() {
        let mut app = in_headset("");
        let look = |app: &mut App| {
            let mut menus = app
                .world_mut()
                .query_filtered::<(&UiRoot, &Drawn), With<PanelMenu>>();
            let (ui, drawn) = menus.single(app.world()).unwrap();
            let fly = drawn.entity(find(&ui.tree, "fly")).unwrap();
            let at = (app.world().get::<UiGlobalTransform>(fly).unwrap()).translation;
            let hidden = ui.tree.element(find(&ui.tree, "noclip_room")).hidden;
            let mut players = app.world_mut().query::<&Player>();
            let mode = players.single(app.world());
            (at, hidden, mode.unwrap().mode())
        };
        let (at, hidden, _) = look(&mut app);
        assert!(hidden);
        press::<PanelMenu>(&mut app, "fly");
        assert_eq!(look(&mut app), (at, false, Mode::Flying));
        press::<PanelMenu>(&mut app, "noclip");
        assert_eq!(look(&mut app), (at, false, Mode::Noclip));
        press::<PanelMenu>(&mut app, "noclip");
        assert_eq!(look(&mut app), (at, false, Mode::Flying));
        press::<PanelMenu>(&mut app, "noclip");
        press::<PanelMenu>(&mut app, "fly");
        assert_eq!(look(&mut app), (at, true, Mode::Walking));
    }

    #[test]
    fn the_laser_is_only_on_the_panel_where_something_shows() {
        let mut app = in_headset("");
        // With both its shelves, the menu is as tall as it gets.
        travel(&mut app, &example("meadow"));
        travel(&mut app, &example(""));
        app.world_mut().resource_mut::<Panel>().open = true;
        for n in 0..12 {
            let address = place::Address::parse(&format!("place://a.com/{n}")).unwrap();
            let mut bookmarks = app.world_mut().resource_mut::<Bookmarks>();
            bookmarks.add(&address, "A bookmark");
        }
        (0..3).for_each(|_| app.update());
        let on = |app: &mut App, pixel: Vec2| {
            let on = move |showing: panels::Showing, panel: Res<Panel>| {
                showing.at(&panel.surface, pixel)
            };
            app.world_mut().run_system_once(on).unwrap()
        };
        let middle = |app: &mut App, id: &str| {
            let mut menus = app
                .world_mut()
                .query_filtered::<(&UiRoot, &Drawn), With<PanelMenu>>();
            let (ui, drawn) = menus.single(app.world()).unwrap();
            let entity = drawn.entity(find(&ui.tree, id)).unwrap();
            (app.world().get::<UiGlobalTransform>(entity).unwrap()).translation
        };
        let fly = middle(&mut app, "fly");
        assert!(on(&mut app, fly));
        assert!(!on(&mut app, Vec2::splat(5.0)));
        press::<PanelMenu>(&mut app, "fly");
        let noclip = middle(&mut app, "noclip");
        assert!(
            (noclip.x - fly.x).abs() <= 1.0 && noclip.y > fly.y,
            "{noclip} {fly}"
        );
        let mut menus = app
            .world_mut()
            .query_filtered::<(&UiRoot, &Drawn), With<PanelMenu>>();
        let (ui, drawn) = menus.single(app.world()).unwrap();
        let room = drawn.entity(find(&ui.tree, "noclip_room")).unwrap();
        let height = app.world().get::<ComputedNode>(room).unwrap().size().y;
        let bottom = noclip.y + height / 2.0;
        assert!(
            height > 40.0 && bottom < panels::PIXELS.y as f32,
            "{bottom}"
        );
        assert!(on(&mut app, noclip));
        press::<PanelMenu>(&mut app, "fly");
        assert!(!on(&mut app, noclip));
    }

    #[test]
    fn the_laser_passes_settings_scrolled_out_of_view() {
        let mut app = in_headset("");
        press::<PanelMenu>(&mut app, "settings");
        let mut screens = app
            .world_mut()
            .query_filtered::<(&UiRoot, &Drawn), With<SettingsScreen>>();
        let (ui, drawn) = screens.single(app.world()).unwrap();
        let [pages, sheet] = [
            drawn.scrolled(find(&ui.tree, "pages")),
            drawn.entity(find(&ui.tree, "sheet")),
        ]
        .map(|entity| {
            let (at, node) = (
                app.world().get::<UiGlobalTransform>(entity.unwrap()),
                app.world().get::<ComputedNode>(entity.unwrap()),
            );
            Rect::from_center_size(at.unwrap().translation, node.unwrap().size())
        });
        let mut on = |y: f32| {
            let pixel = Vec2::new(pages.center().x, y);
            let on = move |showing: panels::Showing, panel: Res<Panel>| {
                showing.at(&panel.surface, pixel)
            };
            app.world_mut().run_system_once(on).unwrap()
        };
        assert!(on(sheet.max.y - 5.0));
        assert!(!on(sheet.max.y + 20.0));
    }

    #[test]
    fn going_back_closes_one_thing_at_a_time_and_then_goes_to_the_last_place() {
        let mut app = in_headset("");
        travel(&mut app, &example("meadow"));
        let back = |app: &mut App| {
            app.world_mut().write_message(GoBack);
            (0..3).for_each(|_| app.update());
        };
        app.world_mut().resource_mut::<Panel>().open = true;
        press::<PanelMenu>(&mut app, "all_bookmarks");
        assert!(shown::<BookmarksScreen>(&mut app));
        let card = app.world_mut().run_system_once(
            |menu: Single<(&UiRoot, &Drawn, &mut Choices), With<PanelMenu>>,
             mut focus: ResMut<InputFocus>| {
                let (ui, drawn, mut choices) = menu.into_inner();
                let to = To::again(example(""));
                choices.open(to, Vec2::ZERO, false, None, (&ui.tree, drawn, &mut focus));
            },
        );
        card.unwrap();
        let choosing = |app: &mut App| {
            let mut menus = app
                .world_mut()
                .query_filtered::<&Choices, With<PanelMenu>>();
            menus.single(app.world()).unwrap().0.is_some()
        };
        app.update();
        assert!(choosing(&mut app));

        back(&mut app);
        assert!(!choosing(&mut app) && shown::<BookmarksScreen>(&mut app));
        back(&mut app);
        assert!(!shown::<BookmarksScreen>(&mut app) && shown::<PanelMenu>(&mut app));
        back(&mut app);
        assert!(!app.world().resource::<Panel>().open);
        assert_eq!(current(&app), example("meadow"));
        back(&mut app);
        run_until_loaded(&mut app, "the last Place");
        assert_eq!(current(&app), example(""));
    }

    #[test]
    fn the_window_keeps_its_bar_in_vr_and_shows_the_headsets_view_only_if_asked() {
        let mut app = in_headset("");
        let eye_on = |app: &mut App| {
            let mut eyes = app.world_mut().query_filtered::<&Camera, With<Eye>>();
            eyes.single(app.world()).unwrap().is_active
        };
        app.world_mut().resource_mut::<Immersive>().0 = true;
        for preview in [false, true] {
            app.world_mut().resource_mut::<VrPreview>().0 = preview;
            (0..2).for_each(|_| app.update());
            assert!(shown::<TopBar>(&mut app));
            assert_eq!(shown::<VrScreen>(&mut app), !preview);
            assert_eq!(eye_on(&mut app), preview);
        }

        app.world_mut().resource_mut::<VrPreview>().0 = false;
        app.update();
        app.insert_resource(XrState::Idle);
        (0..2).for_each(|_| app.update());
        assert!(!shown::<VrScreen>(&mut app) && !shown::<TopBar>(&mut app));
        assert!(eye_on(&mut app));
    }

    #[test]
    fn the_window_never_captures_the_mouse_in_vr() {
        let mut app = in_headset("");
        app.world_mut().write_message(Capture);
        app.update();
        tap(&mut app, KeyCode::Escape);
        app.update();
        let mut cursors = app.world_mut().query::<&CursorOptions>();
        let grab = cursors.single(app.world()).unwrap().grab_mode;
        assert_eq!(grab, CursorGrabMode::None);
    }
}
