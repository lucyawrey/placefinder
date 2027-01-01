use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy_mod_xr::session::{XrState, session_running};
use place::{Address, Text};
use ui::{Color as Token, Drawn, Event, EventKind, IconName, Tree, UiRoot, Value};

use crate::controllers::{Controller, INDEX, Names};
use crate::frame::Fullscreen;
use crate::history::History;
use crate::keybinds::{Action, Input, Keybind, Keybinds, just_pressed, shortcuts};
use crate::last_place::LastPlace;
use crate::mcp::Server;
use crate::menu::{Menu, MenuOpen};
use crate::nav::{change, find};
use crate::places::{DropPlaces, Status};
use crate::player::{Mode, Player};
use crate::restart::{Restart, in_vr};
use crate::settings::{
    ChatFolder, ChatMode, ChatOn, EnterOpens, Home, Immersive, LookSpeed, PanelSizes,
    PortalDistances, PortalDoorways, PortalFrame, Saving, Seated, SmoothTurning, VrMovement,
    VrPreview, shown_folder, typed_folder,
};
use crate::sheets::{self, OpenSheet, Sheet};
use crate::suggestions::{Suggestion, Suggestions, pick};
use crate::window_mode::Buttons;

/// The settings, on a sheet over the dimmed Place, drawn by the UI system from
/// `settings_screen.cml`.
pub struct SettingsScreenPlugin;

impl Plugin for SettingsScreenPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<LastPlace>()
            .init_resource::<Saving>()
            .init_resource::<Immersive>()
            .init_resource::<PanelSizes>()
            .init_resource::<PortalDistances>()
            .init_resource::<PortalFrame>()
            .init_resource::<PortalDoorways>()
            .init_resource::<Keybinds>()
            .init_resource::<VrPreview>()
            .init_resource::<VrMovement>()
            .init_resource::<SmoothTurning>()
            .init_resource::<Seated>()
            .init_resource::<LookSpeed>()
            .init_resource::<ChatFolder>()
            .init_resource::<ChatMode>()
            .init_resource::<ChatOn>()
            .init_resource::<MenuOpen>()
            .add_message::<Fullscreen>()
            .add_systems(Startup, spawn)
            .add_systems(
                Update,
                (hear_key, shortcuts, act, show, start_at_top)
                    .chain()
                    .after(pick)
                    .before(sheets::close),
            )
            .add_systems(Update, restart.run_if(resource_exists::<Restart>));
    }
}

/// The pages share one scrolling box.
fn start_at_top(
    screen: Single<(&UiRoot, &Drawn, &SettingsScreen)>,
    open: Res<OpenSheet>,
    mut last: Local<Option<usize>>,
    mut scrolls: Query<&mut ScrollPosition>,
) {
    let (ui, drawn, screen) = *screen;
    let page = open.is(Sheet::Settings).then_some(screen.group);
    let pages = drawn.scrolled(find(&ui.tree, "pages"));
    if page != *last
        && let Some(mut scroll) = pages.and_then(|pages| scrolls.get_mut(pages).ok())
    {
        scroll.0 = Vec2::ZERO;
        *last = page;
    }
}

/// How many of the address's characters fit in a suggestion without a name.
const LONGEST_ADDRESS: usize = 35;
/// Each group's id, and its name.
const GROUPS: [(&str, Text); 5] = [
    ("general", Text::settings_general),
    ("movement", Text::settings_movement),
    ("controls", Text::settings_controls),
    ("vr", Text::settings_vr),
    ("ai", Text::settings_ai),
];

#[derive(Component, Default)]
pub struct SettingsScreen {
    /// The index in `GROUPS` of the one shown.
    group: usize,
    /// The action that the next key pressed is for, and whether it's its first or second.
    hearing: Option<(Action, usize)>,
    /// Whether the last key pressed for it can't be used.
    refused: bool,
    /// Whether the page's reset button was pressed once, and resets it if pressed again.
    resetting: bool,
    /// Whether the sliders have to be set again.
    reset: bool,
    /// Whether the home address has focus.
    editing: bool,
    /// What's wrong with the home address typed.
    bad_home: Option<String>,
    /// Whether the chat's folder has focus.
    editing_folder: bool,
    /// Whether the folder typed isn't there.
    bad_folder: bool,
    /// The profile of the controller picked to list the buttons of, in place of the one in use.
    controller: Option<String>,
}

/// The buttons that show and change keys: each action's first and second, and the id.
fn key_buttons() -> impl Iterator<Item = (Action, usize, String)> {
    Action::ALL.into_iter().flat_map(|action| {
        let field = action.field();
        [(action, 0, field.into()), (action, 1, format!("{field}_2"))]
    })
}

fn read() -> Tree {
    let mut tree = ui::read("settings_screen.cml", include_str!("settings_screen.cml"))
        .expect("the settings' file reads");
    let title = find(&tree, "title");
    tree.update(title, |e| e.text = Text::settings.get().into());
    let done = find(&tree, "done");
    tree.update(done, |e| e.tooltip = Text::close_settings.get().into());
    for (id, text) in [
        ("mode_name", Text::window_modes),
        ("enter_name", Text::what_enter_does),
        ("moving_name", Text::how_you_move),
        ("move_walk", Text::move_walk),
        ("move_teleport", Text::move_teleport),
        ("move_both", Text::move_both),
        ("turning_name", Text::how_you_turn),
        ("turn_steps", Text::turn_in_steps),
        ("turn_smooth", Text::turn_smoothly),
        ("vr_buttons_name", Text::vr_buttons),
        ("vr_walk_name", Text::vr_walk),
        ("vr_turn_name", Text::vr_turn),
        ("vr_teleport_name", Text::vr_teleport),
        ("vr_jump_name", Text::jump),
        ("vr_back_name", Text::back),
        ("vr_menu_name", Text::open_the_menu),
        ("vr_press_name", Text::press_control),
        ("vr_right_click_name", Text::right_click_menu),
        ("enter_goes", Text::go_there),
        ("enter_opens", Text::open_portal),
        ("keys_for_moving_label", Text::keys_for_moving),
        ("walk_forward_label", Text::walk_forward),
        ("walk_back_label", Text::walk_back),
        ("walk_left_label", Text::walk_left),
        ("walk_right_label", Text::walk_right),
        ("jump_label", Text::jump),
        ("fly_up_label", Text::fly_up),
        ("fly_down_label", Text::fly_down),
        ("look_speed_label", Text::look_speed),
        ("keys_for_browsing_label", Text::keys_for_browsing),
        ("go_to_address_label", Text::go_to_address),
        ("fixed_keys_label", Text::fixed_keys),
        ("open_the_menu_label", Text::open_the_menu),
        ("next_control_label", Text::next_control),
        ("press_control_label", Text::press_control),
        ("right_click_menu_label", Text::right_click_menu),
        ("back_label", Text::back),
        ("forward_label", Text::forward),
        ("reload_label", Text::reload),
        ("fullscreen_label", Text::fullscreen),
        ("chat_label", Text::chat),
        ("chat_folder_label", Text::default_chat_folder),
        ("chat_mode_label", Text::default_chat_mode),
        ("ai_chat", Text::turn_chat_on),
        ("external_mcp", Text::external_mcp),
        ("drop_places_text", Text::drop_places),
        ("account_label", Text::account),
        ("account_plan_text", Text::sign_in_plan),
        ("account_console_text", Text::sign_in_console),
        ("account_cancel_text", Text::sign_in_cancel),
        ("account_leave_text", Text::sign_out),
    ] {
        let id = find(&tree, id);
        tree.update(id, |e| e.text = text.get().into());
    }
    for id in ["chat_row", "to_ai"] {
        let row = find(&tree, id);
        tree.update(row, |e| e.hidden = !cfg!(feature = "agent-chat"));
    }
    tree
}

fn spawn(mut commands: Commands) {
    let mut tree = read();
    let list = Suggestions::add(&mut tree, ["home", "homes", "homes"], 30.0);
    commands.spawn((
        sheets::root("Settings", Sheet::Settings, tree),
        SettingsScreen::default(),
        list,
    ));
}

/// Whether Backspace takes the key away instead of being bound.
fn removable(binds: &Keybinds, action: Action, which: usize) -> bool {
    which == 1 && binds.get(action)[1].is_some()
}

/// Takes the next key pressed, with the modifiers held, for the action that's waiting for one.
fn hear_key(
    screen: Single<(&UiRoot, &Drawn, &mut SettingsScreen)>,
    focus: Res<InputFocus>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut mouse: ResMut<ButtonInput<MouseButton>>,
    mut binds: ResMut<Keybinds>,
    mut saving: ResMut<Saving>,
) {
    let (ui, drawn, mut screen) = screen.into_inner();
    let Some((action, which)) = screen.hearing else {
        return;
    };
    let button = key_buttons().find(|(a, w, _)| (*a, *w) == (action, which));
    if focus.get() != button.and_then(|(_, _, id)| drawn.entity(find(&ui.tree, &id))) {
        (screen.hearing, screen.refused) = (None, false);
        return;
    }
    let Some(input) = just_pressed(&keys, &mouse) else {
        return;
    };
    let bind = Keybind::held(input, &keys);
    // Neither Escape nor what's bound does anything else this time.
    match input {
        Input::Key(key) => _ = keys.clear_just_pressed(key),
        Input::Mouse(button) => _ = mouse.clear_just_pressed(button),
    }
    let removes = input == Input::Key(KeyCode::Backspace) && removable(&binds, action, which);
    if removes {
        binds.remove_second(action);
    }
    if input == Input::Key(KeyCode::Escape) {
        (screen.hearing, screen.refused) = (None, false);
    } else if removes || binds.set(action, which, bind) {
        saving.text(action.field(), &binds.text(action));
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
    roots: Query<&UiRoot, Or<(With<SettingsScreen>, With<Buttons>, With<Menu>)>>,
    status: Res<Status>,
    last: Res<LastPlace>,
    restart: Res<Restart>,
    headset: Option<Res<XrState>>,
    mut saving: ResMut<Saving>,
    mut exit: MessageWriter<AppExit>,
) {
    let asked = events.read().any(|e| {
        e.kind == EventKind::Activate
            && roots.get(e.root).is_ok_and(|ui| {
                ["restart", "switch_vr"].contains(&ui.tree.element(e.element).id.as_str())
            })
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
    screen: Single<(Entity, &UiRoot, &Drawn, &mut SettingsScreen, &Suggestions)>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    open: Res<OpenSheet>,
    mut focus: ResMut<InputFocus>,
    mut player: Single<&mut Player>,
    mut home: ResMut<Home>,
    (mut folder, mut chat_mode, mut chat_on, mut mcp): (
        ResMut<ChatFolder>,
        ResMut<ChatMode>,
        ResMut<ChatOn>,
        Option<ResMut<Server>>,
    ),
    mut last: ResMut<LastPlace>,
    mut enter: ResMut<EnterOpens>,
    (mut immersive, mut preview, mut moving, mut smooth, mut seated, mut look, mut binds): (
        ResMut<Immersive>,
        ResMut<VrPreview>,
        ResMut<VrMovement>,
        ResMut<SmoothTurning>,
        ResMut<Seated>,
        ResMut<LookSpeed>,
        ResMut<Keybinds>,
    ),
    (mut distances, mut frame, mut doorways): (
        ResMut<PortalDistances>,
        ResMut<PortalFrame>,
        ResMut<PortalDoorways>,
    ),
    mut panels: ResMut<PanelSizes>,
    mut saving: ResMut<Saving>,
    mut drop_places: MessageWriter<DropPlaces>,
) {
    let (root, ui, drawn, mut screen, list) = screen.into_inner();
    let typed_home = find(&ui.tree, "home");
    let mut new_home = None;
    let typed_path = find(&ui.tree, "chat_folder");
    let mut new_folder = None;
    let group = GROUPS[screen.group].0;
    screen.resetting =
        screen.resetting && drawn.entity(find(&ui.tree, &format!("reset_{group}"))) == focus.get();
    for event in events.read().filter(|e| e.root == root) {
        let id = ui.tree.element(event.element).id.as_str();
        match &event.kind {
            EventKind::Change(Value::Bool(on)) if id == "fly" => player.fly(*on),
            EventKind::Change(Value::Bool(on)) if id == "noclip" => player.noclip(*on),
            EventKind::Change(Value::Bool(on)) if id == "vr_preview" => {
                preview.0 = *on;
                saving.flag(id, *on);
            }
            EventKind::Change(Value::Bool(on)) if id == "ai_chat" => {
                chat_on.0 = *on;
                saving.flag(id, *on);
            }
            EventKind::Change(Value::Bool(on)) if id == "external_mcp" => {
                if let Some(mcp) = &mut mcp {
                    mcp.on = *on;
                }
                saving.flag(id, *on);
            }
            EventKind::Change(Value::Bool(on)) if id == "seated" => {
                seated.0 = *on;
                saving.flag(id, *on);
            }
            EventKind::Change(Value::Bool(on)) if id == "portal_frame" => {
                frame.0 = *on;
                saving.flag(id, *on);
            }
            EventKind::Change(Value::Bool(on)) if id == "portal_doorways" => {
                doorways.0 = *on;
                saving.flag(id, *on);
            }
            EventKind::Change(value) if id == "immersive" => {
                immersive.turn(value.text() == "immersive", &mut saving);
            }
            EventKind::Change(Value::Bool(on)) => {
                last.turn(*on);
                saving.flag(id, *on);
            }
            EventKind::Change(value) if id == "chat_mode" => {
                let chosen = ChatMode::ALL.iter().find(|(_, id, _)| *id == value.text());
                if let Some((name, _, chosen)) = chosen {
                    *chat_mode = *chosen;
                    saving.choice(id, name);
                }
            }
            EventKind::Change(value) if id == "moving" => {
                let chosen = VrMovement::ALL
                    .iter()
                    .find(|(name, _)| *name == value.text());
                if let Some((name, chosen)) = chosen {
                    *moving = *chosen;
                    saving.choice("vr_movement", name);
                }
            }
            EventKind::Change(value) if id == "turning" => {
                smooth.0 = value.text() == "smooth";
                saving.flag("smooth_turning", smooth.0);
            }
            EventKind::Change(value) if id == "controller" => {
                screen.controller = Some(value.text().into());
            }
            EventKind::Change(value) if id == "enter" => {
                enter.turn(value.text() == "open", &mut saving);
            }
            EventKind::Change(_) if id == "home" => screen.bad_home = None,
            EventKind::Change(_) if id == "chat_folder" => screen.bad_folder = false,
            EventKind::Submit(text) if id == "chat_folder" => new_folder = Some(&**text),
            EventKind::Submit(text) => {
                if list.picked().is_some() {
                    focus.clear();
                }
                new_home = Some(list.picked().map_or(&**text, |s| &s.address));
            }
            EventKind::Settle(value) if id == "portal_load_distance" => {
                distances.load = *value;
                saving.number(id, *value);
            }
            EventKind::Settle(value) if id == "opened_portal_distance" => {
                distances.opened = *value;
                saving.number(id, *value);
            }
            EventKind::Settle(value) if id == "look_speed" => {
                look.0 = *value;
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
            EventKind::Activate if id.starts_with("reset_") => {
                screen.reset = screen.resetting;
                screen.resetting = !screen.resetting;
            }
            EventKind::Activate if id == "drop_places" => {
                drop_places.write(DropPlaces::All);
            }
            EventKind::Activate => match id {
                _ if key_buttons().any(|(.., button)| button == id) => {
                    screen.hearing = (key_buttons().find(|(.., button)| button == id))
                        .map(|(action, which, _)| (action, which));
                }
                _ if list.pressed(event.element).is_some() => {
                    new_home = list.pressed(event.element).map(|s| &*s.address);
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
    if screen.reset {
        let mut fields = Vec::new();
        match group {
            "general" => {
                immersive.0 = false;
                last.turn(false);
                enter.0 = false;
                *home = Home::default();
                *distances = PortalDistances::default();
                *frame = PortalFrame::default();
                *doorways = PortalDoorways::default();
                screen.bad_home = None;
                fields.extend([
                    "immersive",
                    "start_at_last_place",
                    "enter_opens_portals",
                    "home",
                    "portal_load_distance",
                    "opened_portal_distance",
                    "portal_frame",
                    "portal_doorways",
                ]);
            }
            "ai" => {
                *folder = ChatFolder::default();
                *chat_mode = ChatMode::default();
                *chat_on = ChatOn::default();
                screen.bad_folder = false;
                if let Some(mcp) = &mut mcp {
                    mcp.on = false;
                }
                fields.extend(["chat_folder", "chat_mode", "ai_chat", "external_mcp"]);
            }
            "controls" => {
                *binds = Keybinds::default();
                *look = LookSpeed::default();
                fields.extend(Action::ALL.map(Action::field));
                fields.push("look_speed");
            }
            _ => {
                preview.0 = false;
                panels.menu = PanelSizes::default().menu;
                *moving = VrMovement::default();
                smooth.0 = false;
                seated.0 = false;
                fields.extend([
                    "vr_preview",
                    "vr_movement",
                    "smooth_turning",
                    "seated",
                    "menu_panel_width",
                    "menu_panel_distance",
                ]);
            }
        }
        saving.forget(&fields);
    }
    let editing = open.is(Sheet::Settings) && list.focused(drawn, &focus);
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
    let editing_folder = drawn
        .entity(typed_path)
        .is_some_and(|e| focus.get() == Some(e));
    if screen.editing_folder && !editing_folder {
        new_folder = new_folder.or(Some(ui.tree.element(typed_path).value.text()));
    }
    screen.editing_folder = editing_folder;
    if let Some(text) = new_folder {
        let typed = typed_folder(text).map(ChatFolder);
        screen.bad_folder = typed.is_none();
        if let Some(typed) = typed.filter(|typed| *typed != *folder) {
            match typed == ChatFolder::default() {
                true => saving.forget(&["chat_folder"]),
                false => saving.text("chat_folder", &typed.0.to_string_lossy()),
            }
            *folder = typed;
        }
    }
    if editing && !list.shown.is_empty() && keys.just_pressed(KeyCode::Escape) {
        // It only closes the list this time.
        keys.clear_just_pressed(KeyCode::Escape);
        focus.clear();
    }
}

fn show(
    screen: Single<(&mut UiRoot, &mut SettingsScreen, &mut Suggestions)>,
    open: Res<OpenSheet>,
    status: Res<Status>,
    history: Res<History>,
    player: Single<&Player>,
    binds: Res<Keybinds>,
    home: Res<Home>,
    (folder, chat_mode, chat_on, mcp): (
        Res<ChatFolder>,
        Res<ChatMode>,
        Res<ChatOn>,
        Option<Res<Server>>,
    ),
    last: Res<LastPlace>,
    enter: Res<EnterOpens>,
    immersive: Res<Immersive>,
    (preview, moving, smooth, seated, look): (
        Res<VrPreview>,
        Res<VrMovement>,
        Res<SmoothTurning>,
        Res<Seated>,
        Res<LookSpeed>,
    ),
    (distances, frame, doorways): (Res<PortalDistances>, Res<PortalFrame>, Res<PortalDoorways>),
    panels: Res<PanelSizes>,
    saving: Res<Saving>,
    (headset, controllers): (Option<Res<XrState>>, Query<&Controller>),
) {
    let in_vr = in_vr(headset.as_ref().map(Res::clone));
    let (mut ui, mut screen, mut list) = screen.into_inner();
    let tree = &mut ui.tree;
    let mut set = |id: &str, to: &dyn Fn(&mut ui::Element)| {
        let id = find(tree, id);
        change(tree, id, to);
    };
    if open.is_changed() {
        let first = if in_vr { "vr" } else { "general" };
        *screen = SettingsScreen {
            group: GROUPS.iter().position(|(g, _)| *g == first).unwrap(),
            ..default()
        };
    }
    if open.is_changed() || screen.reset {
        screen.reset = false;
        // Dragging changes them on the sheet before they apply.
        set("portal_load_distance", &|e| {
            e.value = Value::Number(distances.load)
        });
        set("opened_portal_distance", &|e| {
            e.value = Value::Number(distances.opened)
        });
        set("look_speed", &|e| e.value = Value::Number(look.0));
        set("width", &|e| e.value = Value::Number(panels.menu.width));
        set("distance", &|e| {
            e.value = Value::Number(panels.menu.distance)
        });
    }
    if !open.is(Sheet::Settings) {
        return;
    }
    for (group, _) in GROUPS.iter().filter(|(group, _)| *group != "movement") {
        set(&format!("reset_{group}_text"), &|e| {
            (e.text, e.color) = match screen.resetting {
                true => (Text::reset_page_sure.get().into(), Some(Token::Danger)),
                false => (Text::reset_page.get().into(), None),
            };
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

    let locked = (status.current.as_ref()).is_some_and(|c| c.manifest.movement.locked());
    let mode = player.mode();
    let in_headset = session_running(headset);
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
        e.disabled = locked;
    });
    set("noclip", &|e| {
        e.checked = mode == Mode::Noclip;
        e.disabled = locked;
    });
    for (action, which, id) in key_buttons() {
        let hearing = screen.hearing == Some((action, which));
        let bind = binds.get(action)[which];
        set(&id, &|e| {
            e.hidden = which == 1 && binds.get(action)[0].is_none();
            // Without a key, it's a button that adds one, not a key called +.
            e.background = Some(match bind {
                Some(_) => Token::Background,
                None => Token::Clear,
            });
            e.tooltip = match bind {
                Some(_) => Text::change_key.get().into(),
                None => Text::add_key.get().into(),
            };
            e.border_color = Some(if hearing { Token::Accent } else { Token::Line });
        });
        set(&format!("{id}_shown"), &|e| {
            e.color = bind.is_none().then_some(Token::Muted);
            e.text = match hearing {
                true => "…".into(),
                false => bind.map_or_else(|| "+".into(), |bind| bind.to_string()),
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
    set("seated", &|e| e.checked = seated.0);
    set("portal_frame", &|e| e.checked = frame.0);
    set("portal_doorways", &|e| e.checked = doorways.0);
    set("moving", &|e| {
        let name = (VrMovement::ALL.iter()).find(|(_, m)| m == &*moving);
        e.value = Value::Text(name.unwrap().0.into());
    });
    set("turning", &|e| {
        let how = if smooth.0 { "smooth" } else { "steps" };
        e.value = Value::Text(how.into());
    });
    let controller = (screen.controller.as_deref())
        .or_else(|| controllers.iter().find_map(Controller::profile))
        .unwrap_or(INDEX);
    set("controller", &|e| e.value = Value::Text(controller.into()));
    let names = Names::new(controller);
    let teleports_with = match *moving {
        VrMovement::Teleport => "Left",
        _ => "Right",
    };
    set("vr_walk_row", &|e| {
        e.hidden = *moving == VrMovement::Teleport
    });
    set("vr_teleport_row", &|e| {
        e.hidden = *moving == VrMovement::Walk
    });
    for (id, button) in [
        ("vr_walk_with", format!("Left {}", names.stick)),
        ("vr_turn_with", format!("Right {} Sideways", names.stick)),
        (
            "vr_teleport_with",
            format!("{teleports_with} {} Forward", names.stick),
        ),
        ("vr_jump_with", names.jump.into()),
        ("vr_back_with", names.back.into()),
        ("vr_menu_with", names.menu.into()),
        ("vr_press_with", "Trigger".into()),
        ("vr_right_click_with", "Grip".into()),
    ] {
        set(id, &|e| e.text.clone_from(&button));
    }
    set("enter", &|e| {
        let does = if enter.0 { "open" } else { "go" };
        e.value = Value::Text(does.into());
    });
    set("home", &|e| {
        if !screen.editing && screen.bad_home.is_none() {
            e.value = Value::Text(home.0.clone());
        }
    });
    set("ai_chat", &|e| e.checked = chat_on.0);
    set("chat_mode", &|e| {
        e.value = Value::Text(chat_mode.id().into())
    });
    let address = mcp.as_ref().and_then(|mcp| mcp.address());
    set("external_mcp", &|e| {
        e.checked = mcp.as_ref().is_some_and(|mcp| mcp.on);
    });
    set("chat_folder", &|e| {
        if !screen.editing_folder && !screen.bad_folder {
            e.value = Value::Text(shown_folder(&folder.0));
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
        "ai" if screen.bad_folder => (Text::chat_folder_missing.get(), Token::Danger),
        "ai" => match mcp.as_ref().and_then(|mcp| mcp.problem.as_deref()) {
            Some(problem) => (problem, Token::Danger),
            None => (address.as_deref().unwrap_or_default(), Token::Muted),
        },
        "general" => (
            screen.bad_home.as_deref().unwrap_or_default(),
            Token::Danger,
        ),
        "movement" if locked => (Text::flying_locked.get(), Token::Muted),
        "controls" if screen.refused => (Text::key_taken.get(), Token::Danger),
        "controls" if (screen.hearing).is_some_and(|(a, which)| removable(&binds, a, which)) => {
            (Text::press_key_or_remove.get(), Token::Muted)
        }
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
    let speed = tree.element(find(tree, "look_speed")).value.number();
    let id = find(tree, "look_speed_shown");
    change(tree, id, |e| e.text = format!("{speed:.1}"));
    let id = find(tree, "problem");
    change(tree, id, |e| {
        e.text = (saving.problem.as_ref())
            .map(|problem| Text::settings_not_saved.fill(&[("error", problem)]))
            .unwrap_or_default();
    });
}

#[cfg(test)]
mod tests {
    use crate::headset::Connected;
    use bevy::input::ButtonState;
    use bevy::input::mouse::MouseButtonInput;
    use bevy::input_focus::FocusCause;
    use bevy::window::PrimaryWindow;

    use super::*;
    use crate::controllers::{TOUCH, VIVE};
    use crate::frame::FramePlugin;
    use crate::history::HistoryPlugin;
    use crate::places::tests::{add_walking, app_with, current, example, tap, travel};
    use crate::sheets::SheetsPlugin;
    use crate::top_bar::{TopBar, TopBarPlugin};
    use crate::waiting::until;
    use crate::window_mode::Corner;

    fn opened(place: &str) -> App {
        let mut app = app_with(|app| {
            add_walking(app);
            app.add_plugins((HistoryPlugin, TopBarPlugin, FramePlugin, SheetsPlugin));
        });
        travel(&mut app, &example(place));
        app.update();
        app.world_mut().resource_mut::<OpenSheet>().0 = Some(Sheet::Settings);
        app.update();
        app
    }

    fn send(app: &mut App, id: &str, kind: EventKind) {
        send_on::<SettingsScreen>(app, id, kind);
    }

    fn send_on<T: Component>(app: &mut App, id: &str, kind: EventKind) {
        let mut screens = app
            .world_mut()
            .query_filtered::<(Entity, &UiRoot), With<T>>();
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
    fn each_page_opens_at_its_top() {
        let mut app = opened("");
        let mut screens = app
            .world_mut()
            .query_filtered::<(&UiRoot, &Drawn), With<SettingsScreen>>();
        let (ui, drawn) = screens.single(app.world()).unwrap();
        let pages = drawn.scrolled(find(&ui.tree, "pages")).unwrap();
        app.world_mut()
            .get_mut::<ScrollPosition>(pages)
            .unwrap()
            .0
            .y = 50.0;
        app.update();
        let scrolled = |app: &App| app.world().get::<ScrollPosition>(pages).unwrap().0.y;
        assert_eq!(scrolled(&app), 50.0);
        send(&mut app, "to_controls", EventKind::Activate);
        assert_eq!(scrolled(&app), 0.0);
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
                    chat: None,
                })
            );
        }
    }

    #[test]
    fn the_bar_and_menu_have_a_way_into_vr_with_a_headset_connected_and_out_of_it_in_vr() {
        for (headset, connected, vr) in [
            (XrState::Unavailable, false, None),
            (XrState::Unavailable, true, Some(true)),
            (XrState::Idle, false, Some(false)),
            (XrState::Running, false, Some(false)),
        ] {
            let mut app = opened("meadow");
            let (send, restart) = std::sync::mpsc::channel();
            let mcp_port = None;
            app.insert_resource(Restart { send, mcp_port });
            app.insert_resource(headset);
            app.insert_resource(Connected(connected));
            app.update();
            let mut roots =
                (app.world_mut()).query_filtered::<&UiRoot, Or<(With<TopBar>, With<Menu>)>>();
            for ui in roots.iter(app.world()) {
                let hidden = ui.tree.element(find(&ui.tree, "switch_vr")).hidden;
                assert_eq!(hidden, vr.is_none(), "{headset:?}");
            }
            let Some(vr) = vr else { continue };
            for send_on in [send_on::<TopBar>, send_on::<Corner>, send_on::<Menu>] {
                send_on(&mut app, "switch_vr", EventKind::Activate);
                assert_eq!(
                    crate::parse(restart.try_recv().unwrap()),
                    Ok(crate::Launch::Client {
                        address: Some(example("meadow")),
                        mcp_port,
                        vr,
                        chat: None,
                    })
                );
            }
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
    fn playing_seated_is_a_setting_that_the_vr_pages_reset_turns_off() {
        let mut app = opened("");
        let seated = |app: &App| app.world().resource::<Seated>().0;
        send(&mut app, "seated", EventKind::Change(Value::Bool(true)));
        assert!(seated(&app));
        assert!(!app.world().resource::<LastPlace>().on);
        reset_vr(&mut app);
        assert!(!seated(&app));
    }

    #[test]
    fn opened_portals_have_a_frame_and_use_doorways_until_turned_off() {
        let mut app = opened("");
        let on = |app: &App| {
            let world = app.world();
            let doorways = world.resource::<PortalDoorways>().0;
            [world.resource::<PortalFrame>().0, doorways]
        };
        assert_eq!(on(&app), [true; 2]);
        for id in ["portal_frame", "portal_doorways"] {
            send(&mut app, id, EventKind::Change(Value::Bool(false)));
        }
        assert_eq!(on(&app), [false; 2]);
        for _ in 0..2 {
            focus(&mut app, "reset_general");
            send(&mut app, "reset_general", EventKind::Activate);
        }
        assert_eq!(on(&app), [true; 2]);
    }

    fn reset_vr(app: &mut App) {
        send(app, "to_vr", EventKind::Activate);
        focus(app, "reset_vr");
        send(app, "reset_vr", EventKind::Activate);
        send(app, "reset_vr", EventKind::Activate);
    }

    #[test]
    fn turning_smoothly_is_a_setting_that_the_vr_pages_reset_turns_off() {
        let mut app = opened("");
        let smooth = |app: &App| app.world().resource::<SmoothTurning>().0;
        let kind = EventKind::Change(Value::Text("smooth".into()));
        send(&mut app, "turning", kind);
        assert!(smooth(&app));
        reset_vr(&mut app);
        assert!(!smooth(&app));
    }

    #[test]
    fn the_vr_page_lists_the_buttons_of_the_controller_in_use_or_picked() {
        let mut app = opened("");
        send(&mut app, "to_vr", EventKind::Activate);
        let shown = |app: &mut App, id: &str| {
            let mut screens = app
                .world_mut()
                .query_filtered::<&UiRoot, With<SettingsScreen>>();
            let tree = &screens.single(app.world()).unwrap().tree;
            tree.element(find(tree, id)).clone()
        };
        assert_eq!(shown(&mut app, "vr_menu_with").text, "Right B");
        app.world_mut().spawn(Controller::new(VIVE, 0));
        app.update();
        assert_eq!(shown(&mut app, "vr_menu_with").text, "Left Menu");
        assert_eq!(shown(&mut app, "vr_walk_with").text, "Left Trackpad");
        let kind = EventKind::Change(Value::Text(TOUCH.into()));
        send(&mut app, "controller", kind);
        assert_eq!(shown(&mut app, "vr_menu_with").text, "Menu");

        let kind = EventKind::Change(Value::Text("Teleport".into()));
        send(&mut app, "moving", kind);
        assert!(shown(&mut app, "vr_walk_row").hidden);
        assert_eq!(
            shown(&mut app, "vr_teleport_with").text,
            "Left Stick Forward"
        );
    }

    #[test]
    fn a_new_key_is_taken_unless_its_in_use_and_escape_cancels_only_that() {
        let mut app = opened("");
        let fly = |app: &App| app.world().resource::<Keybinds>().text(Action::Fly);
        focus(&mut app, "fly_key");
        send(&mut app, "fly_key", EventKind::Activate);
        for used in [KeyCode::KeyV, KeyCode::KeyW, KeyCode::Space] {
            tap(&mut app, used);
            assert_eq!(fly(&app), "F");
        }
        tap(&mut app, KeyCode::KeyG);
        assert_eq!(fly(&app), "G");
        for (key, now) in [(KeyCode::KeyH, "G, H"), (KeyCode::Backspace, "G")] {
            focus(&mut app, "fly_key_2");
            send(&mut app, "fly_key_2", EventKind::Activate);
            tap(&mut app, key);
            assert_eq!(fly(&app), now);
        }
        focus(&mut app, "fly_key");
        send(&mut app, "fly_key", EventKind::Activate);
        tap(&mut app, KeyCode::Escape);
        assert!(app.world().resource::<OpenSheet>().any());
        tap(&mut app, KeyCode::KeyH);
        assert_eq!(fly(&app), "G");
        tap(&mut app, KeyCode::Escape);
        assert!(!app.world().resource::<OpenSheet>().any());
    }

    #[test]
    fn pressing_a_pages_reset_twice_resets_only_that_page() {
        let mut app = opened("");
        let g = Keybind::read("G").unwrap();
        (app.world_mut().resource_mut::<Keybinds>()).set(Action::Fly, 0, g);
        app.world_mut().resource_mut::<VrPreview>().0 = true;
        send(&mut app, "to_controls", EventKind::Activate);
        let fly = |app: &App| app.world().resource::<Keybinds>().text(Action::Fly);
        focus(&mut app, "reset_controls");
        send(&mut app, "reset_controls", EventKind::Activate);
        focus(&mut app, "fly_key");
        app.update();
        focus(&mut app, "reset_controls");
        send(&mut app, "reset_controls", EventKind::Activate);
        assert_eq!(fly(&app), "G", "leaving the button cancels");
        send(&mut app, "reset_controls", EventKind::Activate);
        assert_eq!(fly(&app), "F");
        assert!(app.world().resource::<VrPreview>().0);
    }

    #[test]
    fn loaded_places_are_dropped_with_a_button() {
        let mut app = opened("");
        send(&mut app, "drop_places", EventKind::Activate);
        let asked = app.world().resource::<Messages<DropPlaces>>();
        assert_eq!(asked.len(), 1);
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
        assert!(app.world().resource::<OpenSheet>().any());
        let mut binds = app.world_mut().resource_mut::<Keybinds>();
        assert!(binds.set(Action::Immersive, 0, Keybind::read("G").unwrap()));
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
        let open = |app: &App| app.world().resource::<OpenSheet>().any();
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
    fn keys_go_back_and_forward_and_to_the_address() {
        let mut app = opened("");
        travel(&mut app, &example("meadow"));
        for (button, place) in [(MouseButton::Back, ""), (MouseButton::Forward, "meadow")] {
            let mut windows = (app.world_mut()).query_filtered::<Entity, With<PrimaryWindow>>();
            let window = windows.single(app.world()).unwrap();
            for state in [ButtonState::Pressed, ButtonState::Released] {
                app.world_mut().write_message(MouseButtonInput {
                    button,
                    state,
                    window,
                });
            }
            until(&mut app, |app| current(app) == example(place));
        }
        let mut binds = app.world_mut().resource_mut::<Keybinds>();
        assert!(binds.set(Action::Address, 1, Keybind::read("G").unwrap()));
        tap(&mut app, KeyCode::KeyG);
        let mut bars = (app.world_mut()).query_filtered::<(&UiRoot, &Drawn), With<TopBar>>();
        let (ui, drawn) = bars.single(app.world()).unwrap();
        let address = drawn.entity(find(&ui.tree, "address"));
        assert_eq!(app.world().resource::<InputFocus>().get(), address);
    }

    #[test]
    fn a_chat_folder_that_isnt_there_isnt_kept() {
        let mut app = opened("");
        let folder = |app: &App| app.world().resource::<ChatFolder>().0.clone();
        let here = std::env::current_dir().unwrap();
        let typed = |path: &std::path::Path| EventKind::Submit(path.to_str().unwrap().into());
        send(&mut app, "chat_folder", typed(&here));
        assert_eq!(folder(&app), here);
        send(&mut app, "chat_folder", typed(&here.join("missing")));
        assert_eq!(folder(&app), here);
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
        assert!(!app.world().resource::<OpenSheet>().any());
    }
}
