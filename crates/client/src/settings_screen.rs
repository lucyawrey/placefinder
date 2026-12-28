use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy_mod_xr::session::{XrState, session_running};
use place::{Address, Text};
use ui::{Color as Token, Drawn, Event, EventKind, IconName, Length, Tree, UiRoot, Value};

use crate::added_portals::OpenPortal;
use crate::history::History;
use crate::keybinds::{Action, Keybind, Keybinds, is_modifier, shortcuts};
use crate::labels::WorldText;
use crate::last_place::LastPlace;
use crate::menu::MenuOpen;
use crate::nav::{self, change, find};
use crate::places::{Status, Travel};
use crate::player::{Mode, Player};
use crate::portals::Portal;
use crate::restart::{Restart, in_vr};
use crate::settings::{
    EnterOpens, Home, Immersive, PanelSizes, PortalDistances, Saving, VrPreview,
};
use crate::suggestions::{Suggestion, Suggestions, pick};
use crate::theme::green_islands;
use crate::top_bar::{HEIGHT, Pieces};

/// The settings, on a sheet over the dimmed Place, drawn by the UI system from
/// `settings_screen.cml`.
pub struct SettingsScreenPlugin;

impl Plugin for SettingsScreenPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SettingsOpen>()
            .init_resource::<LastPlace>()
            .init_resource::<Saving>()
            .init_resource::<Immersive>()
            .init_resource::<PanelSizes>()
            .init_resource::<PortalDistances>()
            .init_resource::<Keybinds>()
            .init_resource::<MenuOpen>()
            .init_resource::<VrPreview>()
            .add_systems(Startup, spawn)
            .add_systems(
                Update,
                (hear_key, shortcuts, act, show, hide_labels)
                    .chain()
                    .after(pick)
                    .before(nav::act),
            )
            .add_systems(Update, restart.run_if(resource_exists::<Restart>));
    }
}

#[derive(Resource, Default)]
pub struct SettingsOpen(pub bool);

/// The sheet's size in a window with room for it, in logical pixels.
const SHEET: Vec2 = Vec2::new(880.0, 576.0);
/// The least space beside it.
const BESIDE: f32 = 16.0;
/// How many of the address's characters fit in a suggestion without a name.
const LONGEST_ADDRESS: usize = 35;
/// Each group's id, and its name.
const GROUPS: [(&str, Text); 4] = [
    ("general", Text::settings_general),
    ("movement", Text::settings_movement),
    ("controls", Text::settings_controls),
    ("vr", Text::settings_vr),
];

#[derive(Component, Default)]
pub struct SettingsScreen {
    /// The index in `GROUPS` of the one shown.
    group: usize,
    /// The action that the next key pressed is for.
    hearing: Option<Action>,
    /// Whether the last key pressed for it can't be used.
    refused: bool,
    /// Whether the home address has focus.
    editing: bool,
    /// What's wrong with the home address typed.
    bad_home: Option<String>,
}

fn read() -> Tree {
    let mut tree = ui::read("settings_screen.cml", include_str!("settings_screen.cml"))
        .expect("the settings' file reads");
    let sheet = find(&tree, "sheet");
    tree.update(sheet, |e| {
        e.width = Some(Length::Px(SHEET.x));
        e.height = Some(Length::Px(SHEET.y));
    });
    let title = find(&tree, "title");
    tree.update(title, |e| e.text = Text::settings.get().into());
    for (id, text) in [("done", Text::close_settings)]
        .into_iter()
        .chain(Action::ALL.map(|action| (action.field(), Text::change_key)))
    {
        let id = find(&tree, id);
        tree.update(id, |e| e.tooltip = text.get().into());
    }
    for (id, text) in [
        ("mode_name", Text::window_modes),
        ("enter_name", Text::what_enter_does),
        ("enter_goes", Text::go_there),
        ("enter_opens", Text::open_portal),
    ] {
        let id = find(&tree, id);
        tree.update(id, |e| e.text = text.get().into());
    }
    tree
}

fn spawn(mut commands: Commands) {
    let mut tree = read();
    let list = Suggestions::add(&mut tree, ["home", "homes", "homes"], 30.0);
    let all = tree.root();
    commands.spawn((
        Name::new("Settings"),
        Node {
            position_type: PositionType::Absolute,
            width: percent(100),
            height: percent(100),
            display: Display::None,
            ..default()
        },
        // Over the page, and under the bar.
        GlobalZIndex(1),
        UiRoot {
            tree,
            theme: green_islands(),
            assets: String::new(),
            tab_group: 0,
            see_through: true,
        },
        SettingsScreen::default(),
        list,
        Pieces(vec![all]),
    ));
}

/// Takes the next key pressed, with the modifiers held, for the action that's waiting for one.
fn hear_key(
    screen: Single<(&UiRoot, &Drawn, &mut SettingsScreen)>,
    focus: Res<InputFocus>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut binds: ResMut<Keybinds>,
    mut saving: ResMut<Saving>,
) {
    let (ui, drawn, mut screen) = screen.into_inner();
    let Some(action) = screen.hearing else {
        return;
    };
    if focus.get() != drawn.entity(find(&ui.tree, action.field())) {
        (screen.hearing, screen.refused) = (None, false);
        return;
    }
    let Some(key) = (keys.get_just_pressed().copied()).find(|key| !is_modifier(*key)) else {
        return;
    };
    let bind = Keybind::held(key, &keys);
    // Neither Escape nor what's bound does anything else this time.
    keys.clear_just_pressed(key);
    if key == KeyCode::Escape {
        (screen.hearing, screen.refused) = (None, false);
    } else if binds.set(action, bind) {
        saving.text(action.field(), &bind.to_string());
        (screen.hearing, screen.refused) = (None, false);
    } else {
        screen.refused = true;
    }
}

/// The Places to offer for Home: the current one, then recent ones, without the one it is.
fn homes(status: &Status, history: &History, home: &str) -> Vec<Suggestion> {
    let current = (status.current.iter()).map(|c| (&c.manifest.name, &c.address, IconName::Locate));
    let recent = (history.recent().iter()).map(|e| (&e.name, &e.address, IconName::Clock));
    let mut found: Vec<Suggestion> = Vec::new();
    for (name, address, icon) in current.chain(recent) {
        let address = address.without_fragment().to_string();
        if address != home && found.iter().all(|s| s.address != address) {
            let shown = address.clone();
            found.push(Suggestion::new(
                name,
                address,
                &shown,
                LONGEST_ADDRESS,
                icon,
            ));
        }
    }
    found
}

/// Starts the app again in VR or on the desktop when asked, where the player is.
fn restart(
    mut events: MessageReader<Event>,
    screen: Single<(Entity, &UiRoot), With<SettingsScreen>>,
    status: Res<Status>,
    last: Res<LastPlace>,
    restart: Res<Restart>,
    headset: Option<Res<XrState>>,
    mut saving: ResMut<Saving>,
    mut exit: MessageWriter<AppExit>,
) {
    let (root, ui) = *screen;
    let asked = events.read().any(|e| {
        e.root == root
            && e.kind == EventKind::Activate
            && ui.tree.element(e.element).id == "restart"
    });
    if asked {
        // Starting at the last Place also puts the player back where they stood.
        let current = status.current.as_ref().filter(|_| !last.on);
        let address = current.map(|c| c.address.to_string());
        let vr = !in_vr(headset);
        if !vr {
            saving.flag("vr", false);
        }
        restart.restart(vr, address, &mut exit);
    }
}

/// Does what's pressed, typed or dragged asks for.
fn act(
    mut events: MessageReader<Event>,
    mut travels: MessageReader<Travel>,
    mut opened: MessageReader<OpenPortal>,
    screen: Single<(Entity, &UiRoot, &Drawn, &mut SettingsScreen, &Suggestions)>,
    navs: Query<(&Drawn, &Suggestions), With<nav::Nav>>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut open: ResMut<SettingsOpen>,
    mut focus: ResMut<InputFocus>,
    mut player: Single<&mut Player>,
    mut home: ResMut<Home>,
    mut last: ResMut<LastPlace>,
    mut enter: ResMut<EnterOpens>,
    (mut immersive, mut preview): (ResMut<Immersive>, ResMut<VrPreview>),
    mut distances: ResMut<PortalDistances>,
    mut panels: ResMut<PanelSizes>,
    mut saving: ResMut<Saving>,
) {
    let (root, ui, drawn, mut screen, list) = screen.into_inner();
    let typed_home = find(&ui.tree, "home");
    let mut new_home = None;
    let mut close = travels.read().count() + opened.read().count() > 0;
    for event in events.read().filter(|e| e.root == root) {
        let id = ui.tree.element(event.element).id.as_str();
        match &event.kind {
            EventKind::Change(Value::Bool(on)) if id == "fly" => player.fly(*on),
            EventKind::Change(Value::Bool(on)) if id == "noclip" => player.noclip(*on),
            EventKind::Change(Value::Bool(on)) if id == "vr_preview" => {
                preview.0 = *on;
                saving.flag(id, *on);
            }
            EventKind::Change(value) if id == "immersive" => {
                immersive.turn(value.text() == "immersive", &mut saving);
            }
            EventKind::Change(Value::Bool(on)) => {
                last.turn(*on);
                saving.flag(id, *on);
            }
            EventKind::Change(value) if id == "enter" => {
                enter.turn(value.text() == "open", &mut saving);
            }
            EventKind::Change(_) if id == "home" => screen.bad_home = None,
            EventKind::Submit(text) => {
                if list.picked().is_some() {
                    focus.clear();
                }
                new_home = Some(list.picked().unwrap_or(text));
            }
            EventKind::Settle(value) if id == "portal_load_distance" => {
                distances.load = *value;
                saving.number(id, *value);
            }
            EventKind::Settle(value) if id == "opened_portal_distance" => {
                distances.opened = *value;
                saving.number(id, *value);
            }
            EventKind::Settle(value) if id == "width" => {
                panels.menu.width = *value;
                saving.number("menu_panel_width", *value);
            }
            EventKind::Settle(value) => {
                panels.menu.distance = *value;
                saving.number("menu_panel_distance", *value);
            }
            EventKind::Activate => match id {
                "done" => close = true,
                _ if Action::ALL.iter().any(|a| a.field() == id) => {
                    screen.hearing = Action::ALL.into_iter().find(|a| a.field() == id);
                }
                _ if list.pressed(event.element).is_some() => {
                    new_home = list.pressed(event.element);
                    focus.clear();
                }
                _ => {
                    let to = GROUPS
                        .iter()
                        .position(|(g, _)| id.strip_prefix("to_") == Some(g));
                    screen.group = to.unwrap_or(screen.group);
                }
            },
            _ => {}
        }
    }
    let editing = open.0 && list.focused(drawn, &focus);
    if screen.editing && !editing {
        new_home = new_home.or(Some(ui.tree.element(typed_home).value.text()));
    }
    screen.editing = editing;
    if let Some(text) = new_home {
        match Address::parse(text).map(|address| address.to_string()) {
            Ok(address) => {
                if address != home.0 {
                    saving.text("home", &address);
                    home.0 = address;
                }
                screen.bad_home = None;
            }
            Err(e) => screen.bad_home = Some(e.to_string()),
        }
    }
    let typing = (navs.iter()).any(|(drawn, list)| list.focused(drawn, &focus));
    let escaped = open.0 && !typing && keys.just_pressed(KeyCode::Escape);
    if escaped {
        // It does nothing else this time.
        keys.clear_just_pressed(KeyCode::Escape);
    }
    if escaped && !list.shown.is_empty() {
        focus.clear();
    } else if open.0 && (close || escaped) {
        open.0 = false;
        focus.clear();
    }
}

fn show(
    screen: Single<(
        &mut UiRoot,
        &mut Node,
        &ComputedNode,
        &mut BackgroundColor,
        &mut SettingsScreen,
        &mut Suggestions,
        Has<UiTargetCamera>,
    )>,
    open: Res<SettingsOpen>,
    status: Res<Status>,
    history: Res<History>,
    player: Single<&Player>,
    binds: Res<Keybinds>,
    home: Res<Home>,
    last: Res<LastPlace>,
    enter: Res<EnterOpens>,
    immersive: Res<Immersive>,
    preview: Res<VrPreview>,
    distances: Res<PortalDistances>,
    panels: Res<PanelSizes>,
    saving: Res<Saving>,
    headset: Option<Res<XrState>>,
) {
    let (mut ui, mut node, computed, mut dim, mut screen, mut list, on_panel) = screen.into_inner();
    let tree = &mut ui.tree;
    let mut set = |id: &str, to: &dyn Fn(&mut ui::Element)| {
        let id = find(tree, id);
        change(tree, id, to);
    };
    if open.is_changed() {
        *screen = SettingsScreen::default();
        node.display = match open.0 {
            true => Display::Flex,
            false => Display::None,
        };
        // Dragging changes them on the sheet before they apply.
        set("portal_load_distance", &|e| {
            e.value = Value::Number(distances.load)
        });
        set("opened_portal_distance", &|e| {
            e.value = Value::Number(distances.opened)
        });
        set("width", &|e| e.value = Value::Number(panels.menu.width));
        set("distance", &|e| {
            e.value = Value::Number(panels.menu.distance)
        });
    }
    if !open.0 {
        return;
    }
    // Nothing is behind it on the headset's panel, which has no bar either.
    let (behind, bar) = match on_panel {
        true => (Color::NONE, BESIDE),
        false => (self::dim(), HEIGHT),
    };
    dim.set_if_neq(BackgroundColor(behind));
    let space = computed.size() * computed.inverse_scale_factor();
    // It isn't laid out yet in the frame it opens.
    if space != Vec2::ZERO {
        let sheet = SHEET
            .min(space - 2.0 * Vec2::new(BESIDE, bar))
            .max(Vec2::ZERO);
        set("sheet", &|e| {
            e.width = Some(Length::Px(sheet.x));
            e.height = Some(Length::Px(sheet.y));
        });
    }
    set("page", &|e| e.text = GROUPS[screen.group].1.get().into());
    for (at, (group, name)) in GROUPS.iter().enumerate() {
        let chosen = at == screen.group;
        set(group, &|e| e.hidden = !chosen);
        set(&format!("to_{group}"), &|e| {
            e.background = chosen.then_some(Token::Raised);
        });
        set(&format!("{group}_icon"), &|e| {
            e.color = Some(if chosen { Token::Accent } else { Token::Muted });
        });
        set(&format!("{group}_name"), &|e| {
            e.text = name.get().into();
            e.bold = Some(chosen);
            e.color = Some(if chosen {
                Token::Foreground
            } else {
                Token::Muted
            });
        });
    }

    let locked = (status.current.as_ref()).is_some_and(|c| c.manifest.movement.locked);
    let mode = player.mode();
    let in_vr = in_vr(headset.as_ref().map(Res::clone));
    let in_headset = session_running(headset);
    let disabled = locked || in_headset;
    set("restart_icon", &|e| e.hidden = in_vr);
    set("restart_text", &|e| {
        let text = if in_vr {
            Text::restart_on_desktop
        } else {
            Text::restart_in_vr
        };
        e.text = text.get().into();
    });
    set("fly", &|e| {
        e.checked = mode != Mode::Walking;
        e.disabled = disabled;
    });
    set("noclip", &|e| {
        e.checked = mode == Mode::Noclip;
        e.disabled = disabled;
    });
    for action in Action::ALL {
        let hearing = screen.hearing == Some(action);
        let field = action.field();
        set(field, &|e| {
            e.border_color = Some(if hearing { Token::Accent } else { Token::Line });
        });
        set(&format!("{field}_shown"), &|e| {
            e.text = match hearing {
                true => "…".into(),
                false => binds.get(action).to_string(),
            };
        });
    }

    set("immersive", &|e| {
        let mode = if immersive.0 { "immersive" } else { "browser" };
        e.value = Value::Text(mode.into());
    });
    for id in ["immersive", "mode_browser", "mode_immersive"] {
        set(id, &|e| e.disabled = in_headset);
    }
    set("start_at_last_place", &|e| e.checked = last.on);
    set("vr_preview", &|e| e.checked = preview.0);
    set("enter", &|e| {
        let does = if enter.0 { "open" } else { "go" };
        e.value = Value::Text(does.into());
    });
    set("home", &|e| {
        if !screen.editing && screen.bad_home.is_none() {
            e.value = Value::Text(home.0.clone());
        }
    });
    let typed = tree.element(find(tree, "home")).value.text();
    let offered = match screen.editing && typed == home.0 {
        true => homes(&status, &history, &home.0),
        false => Vec::new(),
    };
    list.show(tree, offered);
    let mut set = |id: &str, to: &dyn Fn(&mut ui::Element)| {
        let id = find(tree, id);
        change(tree, id, to);
    };
    let (note, color) = match GROUPS[screen.group].0 {
        "general" => (
            screen.bad_home.as_deref().unwrap_or_default(),
            Token::Danger,
        ),
        "movement" if locked => (Text::flying_locked.get(), Token::Muted),
        "controls" if screen.refused => (Text::key_taken.get(), Token::Danger),
        "controls" if screen.hearing.is_some() => (Text::press_key.get(), Token::Muted),
        _ => ("", Token::Muted),
    };
    set("note", &|e| {
        e.text = note.into();
        e.color = Some(color);
    });
    for slider in [
        "portal_load_distance",
        "opened_portal_distance",
        "width",
        "distance",
    ] {
        let value = tree.element(find(tree, slider)).value.number();
        let id = find(tree, &format!("{slider}_shown"));
        change(tree, id, |e| e.text = format!("{value:.1} m"));
    }
    let id = find(tree, "problem");
    change(tree, id, |e| {
        e.text = (saving.problem.as_ref())
            .map(|problem| Text::settings_not_saved.fill(&[("error", problem)]))
            .unwrap_or_default();
    });
}

/// What covers the Place under a screen.
pub fn dim() -> Color {
    Color::srgba_u8(21, 23, 20, 227)
}

/// Portal labels are too bright to leave over the dimmed Place. A headset's view never dims.
fn hide_labels(
    open: Res<SettingsOpen>,
    menu: Res<MenuOpen>,
    headset: Option<Res<XrState>>,
    portals: Query<&Children, With<Portal>>,
    mut labels: Query<&mut Visibility, With<WorldText>>,
) {
    let dimmed = (open.0 || menu.0) && !session_running(headset);
    for &child in portals.iter().flatten() {
        if let Ok(mut label) = labels.get_mut(child) {
            label.set_if_neq(match dimmed {
                true => Visibility::Hidden,
                false => Visibility::Inherited,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use bevy::input_focus::FocusCause;

    use super::*;
    use crate::frame::FramePlugin;
    use crate::history::HistoryPlugin;
    use crate::places::tests::{add_walking, app_with, example, tap, travel};
    use crate::top_bar::TopBarPlugin;

    fn opened(place: &str) -> App {
        let mut app = app_with(|app| {
            add_walking(app);
            app.add_plugins((
                HistoryPlugin,
                TopBarPlugin,
                FramePlugin,
                SettingsScreenPlugin,
            ));
        });
        travel(&mut app, &example(place));
        app.update();
        app.world_mut().resource_mut::<SettingsOpen>().0 = true;
        app.update();
        app
    }

    fn send(app: &mut App, id: &str, kind: EventKind) {
        let mut screens = app
            .world_mut()
            .query_filtered::<(Entity, &UiRoot), With<SettingsScreen>>();
        let (root, ui) = screens.single(app.world()).unwrap();
        let element = find(&ui.tree, id);
        app.world_mut().write_message(Event {
            root,
            element,
            kind,
        });
        app.update();
    }

    fn focus(app: &mut App, id: &str) {
        let mut screens = app
            .world_mut()
            .query_filtered::<(&UiRoot, &Drawn), With<SettingsScreen>>();
        let (ui, drawn) = screens.single(app.world()).unwrap();
        let entity = drawn.entity(find(&ui.tree, id)).unwrap();
        let mut focus = app.world_mut().resource_mut::<InputFocus>();
        focus.set(entity, FocusCause::Navigated);
    }

    #[test]
    fn restarting_turns_vr_on_or_off_at_the_same_place() {
        for headset in [None, Some(XrState::Unavailable), Some(XrState::Running)] {
            let mut app = opened("meadow");
            let (send, restart) = std::sync::mpsc::channel();
            app.insert_resource(Restart {
                send,
                mcp_port: Some(7500),
            });
            if let Some(state) = headset {
                app.insert_resource(state);
            }
            self::send(&mut app, "restart", EventKind::Activate);
            assert_eq!(
                crate::parse(restart.try_recv().unwrap()),
                Ok(crate::Launch::Client {
                    address: Some(example("meadow")),
                    mcp_port: Some(7500),
                    vr: headset != Some(XrState::Running),
                })
            );
        }
    }

    #[test]
    fn the_vr_preview_is_its_own_setting() {
        let mut app = opened("");
        let on = EventKind::Change(Value::Bool(true));
        send(&mut app, "vr_preview", on);
        assert!(app.world().resource::<VrPreview>().0);
        assert!(!app.world().resource::<Immersive>().0);
        assert!(!app.world().resource::<LastPlace>().on);
    }

    #[test]
    fn a_new_key_is_taken_unless_its_in_use_and_escape_cancels_only_that() {
        let mut app = opened("");
        let fly = |app: &App| app.world().resource::<Keybinds>().get(Action::Fly).key;
        focus(&mut app, "fly_key");
        send(&mut app, "fly_key", EventKind::Activate);
        for used in [KeyCode::KeyV, KeyCode::KeyW, KeyCode::Space] {
            tap(&mut app, used);
            assert_eq!(fly(&app), KeyCode::KeyF);
        }
        tap(&mut app, KeyCode::KeyG);
        assert_eq!(fly(&app), KeyCode::KeyG);
        send(&mut app, "fly_key", EventKind::Activate);
        tap(&mut app, KeyCode::Escape);
        assert!(app.world().resource::<SettingsOpen>().0);
        tap(&mut app, KeyCode::KeyH);
        assert_eq!(fly(&app), KeyCode::KeyG);
        tap(&mut app, KeyCode::Escape);
        assert!(!app.world().resource::<SettingsOpen>().0);
    }

    #[test]
    fn immersive_mode_is_a_setting_and_has_a_key() {
        let mut app = opened("");
        let on = |app: &App| app.world().resource::<Immersive>().0;
        for wanted in [true, false] {
            let mode = if wanted { "immersive" } else { "browser" };
            let kind = EventKind::Change(Value::Text(mode.into()));
            send(&mut app, "immersive", kind);
            assert_eq!(on(&app), wanted);
        }
        assert!(app.world().resource::<SettingsOpen>().0);
        let mut binds = app.world_mut().resource_mut::<Keybinds>();
        assert!(binds.set(Action::Immersive, Keybind::read("G").unwrap()));
        for wanted in [true, false] {
            tap(&mut app, KeyCode::KeyG);
            assert_eq!(on(&app), wanted);
        }
    }

    #[test]
    fn choosing_a_group_shows_only_its_settings() {
        let mut app = opened("");
        for (chosen, _) in GROUPS {
            send(&mut app, &format!("to_{chosen}"), EventKind::Activate);
            let mut screens = app
                .world_mut()
                .query_filtered::<&UiRoot, With<SettingsScreen>>();
            let tree = &screens.single(app.world()).unwrap().tree;
            for (group, _) in GROUPS {
                let hidden = tree.element(find(tree, group)).hidden;
                assert_eq!(hidden, group != chosen, "{group} with {chosen} chosen");
            }
        }
    }

    #[test]
    fn its_key_opens_and_closes_it_and_can_be_changed() {
        let mut app = opened("");
        let open = |app: &App| app.world().resource::<SettingsOpen>().0;
        let held = |app: &mut App, key| {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.press(KeyCode::AltLeft);
            tap(app, key);
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .release(KeyCode::AltLeft);
        };
        send(&mut app, "to_controls", EventKind::Activate);
        focus(&mut app, "settings_key");
        send(&mut app, "settings_key", EventKind::Activate);
        held(&mut app, KeyCode::KeyP);
        assert!(open(&app), "binding it doesn't press it");
        for now in [false, true] {
            held(&mut app, KeyCode::KeyP);
            assert_eq!(open(&app), now);
        }
        tap(&mut app, KeyCode::KeyP);
        assert!(open(&app), "it needs its modifier");
    }

    #[test]
    fn a_broken_home_address_isnt_kept() {
        let mut app = opened("");
        let home = |app: &App| app.world().resource::<Home>().0.clone();
        let before = home(&app);
        send(&mut app, "home", EventKind::Submit("place://".into()));
        assert_eq!(home(&app), before);
        send(
            &mut app,
            "home",
            EventKind::Submit("place://a.com/x".into()),
        );
        assert_eq!(home(&app), "place://a.com/x");
    }

    #[test]
    fn the_home_address_offers_the_current_place_until_its_home() {
        let mut app = opened("meadow");
        let offered = |app: &mut App| {
            let mut lists =
                (app.world_mut()).query_filtered::<&Suggestions, With<SettingsScreen>>();
            let list = lists.single(app.world()).unwrap();
            list.shown
                .iter()
                .map(|s| s.address.clone())
                .collect::<Vec<_>>()
        };
        assert!(offered(&mut app).is_empty());
        focus(&mut app, "home");
        app.update();
        assert_eq!(offered(&mut app), [example("meadow")]);
        let mut lists =
            (app.world_mut()).query_filtered::<&mut Suggestions, With<SettingsScreen>>();
        lists.single_mut(app.world_mut()).unwrap().picked = Some(0);
        let typed = app.world().resource::<Home>().0.clone();
        send(&mut app, "home", EventKind::Submit(typed));
        assert_eq!(app.world().resource::<Home>().0, example("meadow"));
        focus(&mut app, "home");
        app.update();
        assert!(offered(&mut app).is_empty());
    }

    #[test]
    fn going_somewhere_closes_it() {
        let mut app = opened("");
        travel(&mut app, &example("meadow"));
        assert!(!app.world().resource::<SettingsOpen>().0);
    }
}
