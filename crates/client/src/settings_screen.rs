use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy_mod_xr::session::{XrState, session_running};
use place::{Address, Text};
use ui::{Color as Token, Drawn, Event, EventKind, Length, Tree, UiRoot, Value};

use crate::labels::WorldText;
use crate::places::{Status, Travel};
use crate::player::{Mode, Player};
use crate::portals::Portal;
use crate::settings::{FlyKeys, Home, PanelSizes, Saving, free_key, letter};
use crate::theme::green_islands;
use crate::top_bar::{self, HEIGHT, Pieces, TopBar, change, find};

/// The settings, on a sheet over the dimmed Place, drawn by the UI system from
/// `settings_screen.cml`.
pub struct SettingsScreenPlugin;

impl Plugin for SettingsScreenPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SettingsOpen>()
            .init_resource::<Saving>()
            .init_resource::<PanelSizes>()
            .init_resource::<FlyKeys>()
            .add_systems(Startup, spawn)
            .add_systems(
                Update,
                (hear_key, act, show, hide_labels)
                    .chain()
                    .before(top_bar::act),
            );
    }
}

#[derive(Resource, Default)]
pub struct SettingsOpen(pub bool);

/// The sheet's size in a window with room for it, in logical pixels.
const SHEET: Vec2 = Vec2::new(880.0, 400.0);
/// The least space beside it.
const BESIDE: f32 = 16.0;
const GROUPS: [&str; 4] = ["controls", "movement", "general", "vr"];

#[derive(Component, Default)]
struct SettingsScreen {
    /// The index in `GROUPS` of the one shown.
    group: usize,
    /// The field in `settings.con` that the next key pressed is for.
    hearing: Option<&'static str>,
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
    for (id, text) in [
        ("title", Text::settings),
        ("controls_name", Text::settings_controls),
        ("controls_title", Text::settings_controls),
        ("movement_name", Text::settings_movement),
        ("movement_title", Text::settings_movement),
        ("general_name", Text::settings_general),
        ("general_title", Text::settings_general),
        ("vr_name", Text::settings_vr),
        ("vr_title", Text::settings_vr),
    ] {
        let id = find(&tree, id);
        tree.update(id, |e| e.text = text.get().into());
    }
    for (id, text) in [
        ("done", Text::close_settings),
        ("fly_key", Text::change_key),
        ("noclip_key", Text::change_key),
    ] {
        let id = find(&tree, id);
        tree.update(id, |e| e.tooltip = text.get().into());
    }
    tree
}

fn spawn(mut commands: Commands) {
    let tree = read();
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
        Pieces(vec![all]),
    ));
}

/// Takes the next key pressed for flying or noclip.
fn hear_key(
    screen: Single<(&UiRoot, &Drawn, &mut SettingsScreen)>,
    focus: Res<InputFocus>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut fly_keys: ResMut<FlyKeys>,
    mut saving: ResMut<Saving>,
) {
    let (ui, drawn, mut screen) = screen.into_inner();
    let Some(field) = screen.hearing else {
        return;
    };
    if focus.get() != drawn.entity(find(&ui.tree, field)) {
        (screen.hearing, screen.refused) = (None, false);
        return;
    }
    let Some(&key) = keys.get_just_pressed().next() else {
        return;
    };
    if key == KeyCode::Escape {
        // It closes only this, not the whole screen.
        keys.clear_just_pressed(key);
        (screen.hearing, screen.refused) = (None, false);
        return;
    }
    let FlyKeys { fly, noclip } = &mut *fly_keys;
    let (own, other) = match field {
        "fly_key" => (fly, noclip),
        _ => (noclip, fly),
    };
    match letter(key).filter(|letter| free_key(letter).is_some() && key != *other) {
        Some(letter) => {
            *own = key;
            saving.text(field, &letter);
            (screen.hearing, screen.refused) = (None, false);
        }
        None => screen.refused = true,
    }
}

/// Does what's pressed, typed or dragged asks for.
fn act(
    mut events: MessageReader<Event>,
    mut travels: MessageReader<Travel>,
    screen: Single<(Entity, &UiRoot, &Drawn, &mut SettingsScreen)>,
    bar: Single<(&UiRoot, &Drawn, &TopBar)>,
    keys: Res<ButtonInput<KeyCode>>,
    mut open: ResMut<SettingsOpen>,
    mut focus: ResMut<InputFocus>,
    mut player: Single<&mut Player>,
    mut home: ResMut<Home>,
    mut panels: ResMut<PanelSizes>,
    mut saving: ResMut<Saving>,
) {
    let (root, ui, drawn, mut screen) = screen.into_inner();
    let typed_home = find(&ui.tree, "home");
    let mut new_home = None;
    let mut close = travels.read().count() > 0;
    for event in events.read().filter(|e| e.root == root) {
        let id = ui.tree.element(event.element).id.as_str();
        match &event.kind {
            EventKind::Change(Value::Bool(on)) if id == "fly" => player.fly(*on),
            EventKind::Change(Value::Bool(on)) => player.noclip(*on),
            EventKind::Change(_) if id == "home" => screen.bad_home = None,
            EventKind::Submit(text) => new_home = Some(text.as_str()),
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
                "fly_key" => screen.hearing = Some("fly_key"),
                "noclip_key" => screen.hearing = Some("noclip_key"),
                _ => {
                    let to = GROUPS
                        .iter()
                        .position(|g| id.strip_prefix("to_") == Some(g));
                    screen.group = to.unwrap_or(screen.group);
                }
            },
            _ => {}
        }
    }
    let editing = open.0 && focus.get().is_some() && focus.get() == drawn.entity(typed_home);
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
    let (bar_ui, bar_drawn, bar) = *bar;
    let escaped = keys.just_pressed(KeyCode::Escape) && !bar.focused(bar_ui, bar_drawn, &focus);
    if open.0 && (close || escaped) {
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
    )>,
    open: Res<SettingsOpen>,
    status: Res<Status>,
    player: Single<&Player>,
    fly_keys: Res<FlyKeys>,
    home: Res<Home>,
    panels: Res<PanelSizes>,
    saving: Res<Saving>,
    headset: Option<Res<XrState>>,
) {
    let (mut ui, mut node, computed, mut dim, mut screen) = screen.into_inner();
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
        dim.0 = Color::srgba_u8(21, 23, 20, 227);
        // Dragging changes them on the sheet before they apply.
        set("width", &|e| e.value = Value::Number(panels.menu.width));
        set("distance", &|e| {
            e.value = Value::Number(panels.menu.distance)
        });
    }
    if !open.0 {
        return;
    }
    let space = computed.size() * computed.inverse_scale_factor();
    // It isn't laid out yet in the frame it opens.
    if space != Vec2::ZERO {
        let sheet = SHEET
            .min(space - 2.0 * Vec2::new(BESIDE, HEIGHT))
            .max(Vec2::ZERO);
        set("sheet", &|e| {
            e.width = Some(Length::Px(sheet.x));
            e.height = Some(Length::Px(sheet.y));
        });
    }
    for (at, group) in GROUPS.iter().enumerate() {
        let chosen = at == screen.group;
        set(group, &|e| e.hidden = !chosen);
        set(&format!("to_{group}"), &|e| {
            e.background = chosen.then_some(Token::Raised);
        });
        set(&format!("{group}_icon"), &|e| {
            e.color = Some(if chosen { Token::Accent } else { Token::Muted });
        });
        set(&format!("{group}_name"), &|e| {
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
    let disabled = locked || session_running(headset);
    set("fly", &|e| {
        e.checked = mode != Mode::Walking;
        e.disabled = disabled;
    });
    set("noclip", &|e| {
        e.checked = mode == Mode::Noclip;
        e.disabled = disabled;
    });
    for (field, shown, key) in [
        ("fly_key", "fly_letter", fly_keys.fly),
        ("noclip_key", "noclip_letter", fly_keys.noclip),
    ] {
        let hearing = screen.hearing == Some(field);
        set(field, &|e| {
            e.border_color = Some(if hearing { Token::Accent } else { Token::Line });
        });
        set(shown, &|e| {
            e.text = match hearing {
                true => "…".into(),
                false => letter(key).unwrap_or_default(),
            };
        });
    }
    set("controls_note", &|e| {
        let (text, color) = match screen.hearing {
            Some(_) if screen.refused => (Text::key_taken.get(), Token::Danger),
            Some(_) => (Text::press_key.get(), Token::Muted),
            None => ("", Token::Muted),
        };
        e.text = text.into();
        e.color = Some(color);
    });
    set("movement_note", &|e| {
        e.text = if locked {
            Text::flying_locked.get()
        } else {
            ""
        }
        .into();
    });

    set("home", &|e| {
        if !screen.editing && screen.bad_home.is_none() {
            e.value = Value::Text(home.0.clone());
        }
    });
    set("general_note", &|e| {
        e.text = screen.bad_home.clone().unwrap_or_default();
        e.color = Some(Token::Danger);
    });
    for (slider, shown) in [("width", "width_shown"), ("distance", "distance_shown")] {
        let value = tree.element(find(tree, slider)).value.number();
        let id = find(tree, shown);
        change(tree, id, |e| e.text = format!("{value:.1} m"));
    }
    let id = find(tree, "problem");
    change(tree, id, |e| {
        e.text = (saving.problem.as_ref())
            .map(|problem| Text::settings_not_saved.fill(&[("error", problem)]))
            .unwrap_or_default();
    });
}

/// Portal labels are too bright to leave over the dimmed Place.
fn hide_labels(
    open: Res<SettingsOpen>,
    portals: Query<&Children, With<Portal>>,
    mut labels: Query<&mut Visibility, With<WorldText>>,
) {
    for &child in portals.iter().flatten() {
        if let Ok(mut label) = labels.get_mut(child) {
            label.set_if_neq(match open.0 {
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
    fn a_new_key_is_taken_unless_its_in_use_and_escape_cancels_only_that() {
        let mut app = opened("");
        let fly = |app: &App| app.world().resource::<FlyKeys>().fly;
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
    fn choosing_a_group_shows_only_its_settings() {
        let mut app = opened("");
        for chosen in GROUPS {
            send(&mut app, &format!("to_{chosen}"), EventKind::Activate);
            let mut screens = app
                .world_mut()
                .query_filtered::<&UiRoot, With<SettingsScreen>>();
            let tree = &screens.single(app.world()).unwrap().tree;
            for group in GROUPS {
                let hidden = tree.element(find(tree, group)).hidden;
                assert_eq!(hidden, group != chosen, "{group} with {chosen} chosen");
            }
        }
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
    fn going_somewhere_closes_it() {
        let mut app = opened("");
        travel(&mut app, &example("meadow"));
        assert!(!app.world().resource::<SettingsOpen>().0);
    }
}
