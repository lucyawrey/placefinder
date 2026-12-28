use bevy::ecs::system::SystemParam;
use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::ui::UiGlobalTransform;
use bevy::window::PrimaryWindow;
use place::{Address, Text};
use ui::{
    Color as Token, Drawn, Element, Event, EventKind, IconName, Id, Kind, Tree, UiRoot, Value,
};

use crate::added_portals::OpenPortal;
use crate::frame::{Lights, Maximize};
use crate::history::History;
use crate::places::{Status, Stop, Travel};
use crate::player::{Mode, Player};
use crate::portals::PlaceNames;
use crate::settings::{EnterOpens, Home};
use crate::settings_screen::SettingsOpen;
use crate::suggestions::{
    ADDRESS, Ask, Buttons, LONGEST_NAME, Suggestion, Suggestions, pick, short,
};
use crate::theme::{ThemeFonts, green_islands};

/// The floating bar over the Place, drawn by the UI system from `top_bar.cml`.
pub struct TopBarPlugin;

impl Plugin for TopBarPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<OpenPortal>()
            .init_resource::<ThemeFonts>()
            .init_resource::<Home>()
            .init_resource::<EnterOpens>()
            .init_resource::<SettingsOpen>()
            .add_systems(Startup, spawn)
            .add_systems(
                Update,
                (pick, act, show, lower_words, move_line, make_room).chain(),
            );
    }
}

/// How much of the window's top the bar takes, in logical pixels.
pub const HEIGHT: f32 = 68.0;
/// Where its pieces end, from the window's top, in logical pixels. Above this it acts as one solid
/// bar, though the Place shows between its pieces.
pub const BOTTOM: f32 = 56.0;

/// The pieces of a root that float over the Place, which clicks on don't reach.
#[derive(Component)]
pub struct Pieces(pub Vec<Id>);

#[derive(Component)]
pub struct TopBar {
    /// Whether the card that says why a load failed is open.
    card: bool,
    /// What was typed since the address took focus.
    typed: Option<String>,
}

/// The address's piece, in logical pixels, and the most that the pieces beside it take.
const ADDRESS_WIDTH: f32 = 560.0;
const BESIDE_ADDRESS: f32 = 420.0;
/// How many of the address's characters fit in a suggestion without a name.
const LONGEST_ADDRESS: usize = 50;

pub fn find(tree: &Tree, id: &str) -> Id {
    tree.find(id)
        .unwrap_or_else(|| panic!("the UI's file has no {id}"))
}

/// Changes an element, only if that makes a difference, as a changed one is drawn again.
pub fn change(tree: &mut Tree, id: Id, change: impl FnOnce(&mut Element)) {
    let mut element = tree.element(id).clone();
    change(&mut element);
    if element != *tree.element(id) {
        tree.update(id, |e| *e = element);
    }
}

fn read() -> (Tree, TopBar, Suggestions, Pieces) {
    let mut tree =
        ui::read("top_bar.cml", include_str!("top_bar.cml")).expect("the top bar's file reads");
    for (id, text) in [
        ("back", Text::back),
        ("forward", Text::forward),
        ("home", Text::home),
        ("why", Text::why_failed),
        ("settings", Text::settings),
        ("minimize", Text::minimize_window),
        ("maximize", Text::maximize_window),
        ("close", Text::close_window),
    ] {
        let id = find(&tree, id);
        tree.update(id, |e| e.tooltip = text.get().into());
    }
    let again = find(&tree, "again_text");
    tree.update(again, |e| e.text = Text::try_again.get().into());
    let buttons = find(&tree, "window_buttons");
    tree.update(buttons, |e| e.hidden = cfg!(target_os = "macos"));
    let list = Suggestions::add(
        &mut tree,
        ["address", "suggestions", "suggested"],
        44.0,
        true,
    );
    let pieces = ["left", "middle", "right", "suggestions", "failed"].map(|id| find(&tree, id));
    let bar = TopBar {
        card: false,
        typed: None,
    };
    (tree, bar, list, Pieces(pieces.into()))
}

fn spawn(mut commands: Commands) {
    let (tree, bar, list, pieces) = read();
    commands.spawn((
        Name::new("Top bar"),
        Node {
            width: percent(100),
            ..default()
        },
        // Over the settings.
        GlobalZIndex(2),
        // Clicks between its pieces reach the Place.
        Pickable::IGNORE,
        UiRoot {
            tree,
            theme: green_islands(),
            assets: String::new(),
            // Before the page's group, which is 0, so Tab cycles through the bar and then the page.
            tab_group: -1,
            see_through: true,
        },
        bar,
        list,
        pieces,
    ));
}

impl EnterOpens {
    /// What Enter does, and what it does with Shift.
    fn asks(self) -> [Ask; 2] {
        match self.0 {
            true => [Ask::Open, Ask::Go],
            false => [Ask::Go, Ask::Open],
        }
    }
}

/// Whether Portals can be opened in the current Place: only in one with a scene.
fn can_open(status: &Status) -> bool {
    (status.current.as_ref()).is_some_and(|c| c.manifest.scene.is_some())
}

/// Does what's pressed or typed asks for.
pub fn act(
    mut events: MessageReader<Event>,
    bar: Single<(Entity, &UiRoot, &Drawn, &mut TopBar, &mut Suggestions)>,
    mut status: ResMut<Status>,
    history: Res<History>,
    home: Res<Home>,
    enter: Res<EnterOpens>,
    keys: Res<ButtonInput<KeyCode>>,
    mut focus: ResMut<InputFocus>,
    mut settings: ResMut<SettingsOpen>,
    mut player: Option<Single<&mut Player>>,
    mut window: Option<Single<&mut Window, With<PrimaryWindow>>>,
    mut maximize: MessageWriter<Maximize>,
    mut travel: MessageWriter<Travel>,
    mut open: MessageWriter<OpenPortal>,
    mut stop: MessageWriter<Stop>,
    mut exit: MessageWriter<AppExit>,
) {
    let (root, ui, drawn, mut bar, mut list) = bar.into_inner();
    let step = |entry: Option<usize>| {
        let entry = entry?;
        Some(Travel::step(&history.get(entry)?.address, entry))
    };
    let mut go = None;
    let mut portal = None;
    for event in events.read().filter(|e| e.root == root) {
        let id = ui.tree.element(event.element).id.as_str();
        match &event.kind {
            EventKind::Change(value) if id == "address" => {
                list.pick_first(picks_first(value.text()));
                bar.typed = Some(value.text().into());
            }
            EventKind::Submit(text) if id == "address" => {
                let to = list.picked().unwrap_or(text);
                let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
                match enter.asks()[usize::from(shift)] {
                    Ask::Open if can_open(&status) => portal = Some(to.to_string()),
                    Ask::Open if shift => {}
                    _ => go = Some(Travel::to(to)),
                }
            }
            EventKind::Activate => match id {
                "back" => go = step(history.back()),
                "forward" => go = step(history.forward()),
                "home" => go = Some(Travel::to(&home.0)),
                "reload" if status.loading.is_some() => _ = stop.write(Stop),
                "again" if status.no_room.is_some() => portal = status.no_room.clone(),
                "reload" | "again" => {
                    let current = status.current.as_ref().map(|c| c.address.to_string());
                    go = status.failed.clone().or(current).map(Travel::to);
                }
                "why" => bar.card = !bar.card,
                "flying" => {
                    if let Some(player) = &mut player {
                        match player.mode() {
                            Mode::Noclip => player.noclip(false),
                            _ => player.fly(false),
                        }
                    }
                }
                "settings" => settings.0 = !settings.0,
                "minimize" => {
                    if let Some(window) = &mut window {
                        window.set_minimized(true);
                    }
                }
                "maximize" => _ = maximize.write(Maximize),
                "close" => _ = exit.write(AppExit::Success),
                _ => match list.pressed(event.element) {
                    Some((to, Ask::Go)) => go = Some(Travel::to(to)),
                    Some((to, Ask::Open)) => portal = Some(to.into()),
                    None => {}
                },
            },
            _ => {}
        }
    }
    if go.is_some() || portal.is_some() {
        travel.write_batch(go);
        open.write_batch(portal.map(OpenPortal));
        bar.card = false;
        focus.clear();
    } else if keys.just_pressed(KeyCode::Escape) && list.focused(drawn, &focus) {
        focus.clear();
        status.clear_problems();
    }
}

/// Whether Enter goes to the first suggestion: when what's typed isn't clearly an address.
fn picks_first(typed: &str) -> bool {
    !typed.is_empty() && !typed.contains(['/', ':', '.', '\\'])
}

/// The current Place's Portals, then recent Places, whose name or address has what's typed in it.
fn suggest(typed: &str, status: &Status, history: &History, names: &PlaceNames) -> Vec<Suggestion> {
    let mut found: Vec<Suggestion> = Vec::new();
    let here = (status.current.as_ref()).map(|c| c.address.without_fragment().to_string());
    let mut add = |name: &str, address: &Address, icon| {
        let shown = address.without_fragment().to_string();
        let address = address.to_string();
        // Under the current Place, only what comes after its address.
        let shown = (here.as_deref())
            .and_then(|here| shown.strip_prefix(here))
            .filter(|rest| rest.starts_with('/'))
            .unwrap_or(&shown);
        let typed = typed.to_lowercase();
        // Every address here may share its start, so only a typed address is looked for in it.
        let looked_in = if picks_first(&typed) { shown } else { &address };
        let matches = [name, looked_in]
            .iter()
            .any(|text| text.to_lowercase().contains(&typed));
        if matches && found.iter().all(|s| s.address != address) {
            found.push(Suggestion::new(name, address, shown, LONGEST_ADDRESS, icon));
        }
    };
    if let Some(current) = &status.current {
        for portal in &current.manifest.portals {
            let Ok(address) = current.address.resolve(&portal.target) else {
                continue;
            };
            let known = names.get(&address.without_fragment());
            let name = portal.label.as_deref().or(known);
            add(name.unwrap_or(&portal.target), &address, IconName::Portal);
        }
    }
    for entry in history.recent() {
        add(&entry.name, &entry.address, IconName::Clock);
    }
    found
}

fn show(
    bar: Single<(&mut UiRoot, &Drawn, &mut TopBar, &mut Suggestions)>,
    status: Res<Status>,
    history: Res<History>,
    names: Res<PlaceNames>,
    player: Option<Single<&Player>>,
    lights: Res<Lights>,
    settings: Res<SettingsOpen>,
    enter: Res<EnterOpens>,
    focus: Res<InputFocus>,
    window: Single<&Window, With<PrimaryWindow>>,
) {
    let (mut ui, drawn, mut bar, mut list) = bar.into_inner();
    let focused = list.focused(drawn, &focus);
    if !focused {
        bar.typed = None;
    }
    let suggested = match &bar.typed {
        Some(typed) if !typed.is_empty() => suggest(typed, &status, &history, &names),
        _ => Vec::new(),
    };
    let no_room = status.no_room.is_some();
    if status.error.is_none() && !no_room {
        bar.card = false;
    } else if status.is_changed() && (status.current.is_none() || no_room) {
        // There's nothing else to see, or nothing else says why no Portal opened.
        bar.card = true;
    }
    let not_loaded = status.failed.is_some() && !focused;
    let failed = not_loaded || (no_room && !focused);
    let loading = status.loading.is_some();
    let mode = player.map_or(Mode::Walking, |p| p.mode());

    let tree = &mut ui.tree;
    let mut set = |id: &str, to: &dyn Fn(&mut Element)| {
        let id = find(tree, id);
        change(tree, id, to);
    };
    let width = (window.width() - BESIDE_ADDRESS).clamp(0.0, ADDRESS_WIDTH);
    set("middle", &|e| e.width = Some(ui::Length::Px(width)));
    set("window_buttons_space", &|e| e.hidden = !lights.0);
    for (button, icon, entry) in [
        ("back", "back_icon", history.back()),
        ("forward", "forward_icon", history.forward()),
    ] {
        set(button, &|e| e.disabled = entry.is_none());
        set(icon, &|e| {
            e.disabled = entry.is_none();
            e.color = entry.is_none().then_some(Token::Muted);
        });
    }

    let current = status.current.as_ref();
    let named = current.filter(|_| !focused && !not_loaded && !loading);
    set("name", &|e| {
        e.text = named.map_or(String::new(), |c| short(&c.manifest.name, LONGEST_NAME));
        e.hidden = e.text.is_empty();
    });
    let address = (status.loading.clone())
        .or(status.failed.clone())
        .or(current.map(|c| c.address.to_string()));
    set("address", &|e| {
        if !focused {
            e.value = Value::Text(address.clone().unwrap_or_default());
        }
        let quiet = named.is_some();
        e.color = Some(if quiet { ADDRESS } else { Token::Foreground });
    });
    set("ring", &|e| {
        e.border_color = match (focused, failed) {
            // What the bar grows down to show has an outline that goes around the address too.
            (true, _) if !suggested.is_empty() => None,
            (false, true) if bar.card => None,
            (true, _) => Some(Token::Accent),
            (false, true) => Some(Token::Danger),
            (false, false) => None,
        }
    });
    set("why", &|e| e.hidden = !failed);
    set("before_name", &|e| e.hidden = named.is_none());
    set("reload", &|e| {
        let text = match loading {
            true => Text::stop_loading,
            false => Text::reload,
        };
        e.tooltip = text.get().into();
    });
    set("reload_icon", &|e| {
        e.icon = Some(match loading {
            true => IconName::X,
            false => IconName::RotateCw,
        })
    });
    set("line", &|e| e.hidden = !loading);
    set("failed", &|e| e.hidden = !(bar.card && failed));
    set("failed_title", &|e| {
        let title = if no_room {
            Text::no_room
        } else {
            Text::load_failed
        };
        e.text = title.get().into();
    });
    set("reason", &|e| {
        e.text = status.error.clone().unwrap_or_default();
        e.hidden = e.text.is_empty();
    });

    let noclip = mode == Mode::Noclip;
    set("flying_room", &|e| e.hidden = mode == Mode::Walking);
    set("settings_room", &|e| e.hidden = mode != Mode::Walking);
    set("flying", &|e| {
        let text = match noclip {
            true => Text::stop_noclip,
            false => Text::stop_flying,
        };
        e.tooltip = text.get().into();
    });
    set("flying_icon", &|e| {
        e.icon = Some(match noclip {
            true => IconName::Ghost,
            false => IconName::Navigation,
        })
    });
    set("flying_text", &|e| {
        e.text = if noclip { "Noclip" } else { "Flying" }.into();
    });
    set("settings", &|e| {
        e.background = settings.0.then_some(Token::Raised);
    });
    set("settings_icon", &|e| {
        e.color = settings.0.then_some(Token::Accent);
    });

    let can_open = can_open(&status);
    let asks = match (enter.asks(), can_open) {
        ([Ask::Open, go], false) => [go, go],
        (asks, _) => asks,
    };
    for (id, ask) in ["enter", "shift_enter"].into_iter().zip(asks) {
        let (icon, text) = match ask {
            Ask::Go => (IconName::ArrowRight, Text::go_there),
            Ask::Open => (IconName::PortalOpen, Text::open_portal),
        };
        set(&format!("{id}_icon"), &|e| e.icon = Some(icon));
        set(&format!("{id}_does"), &|e| e.text = text.get().into());
    }
    set("shift_enter", &|e| e.hidden = !can_open);

    let buttons = Buttons {
        enter: asks[0],
        can_open,
    };
    list.show(tree, suggested, Some(buttons));
}

/// Moves text and icons down by the screen pixels that rounding leaves them too high by, which shows
/// in the bar's short pieces. Bevy rounds a line's baseline up to a whole pixel, and layout rounds
/// again when the bar's edge falls between pixels.
fn lower_words(
    mut bar: Single<&mut UiRoot, With<TopBar>>,
    window: Single<&Window, With<PrimaryWindow>>,
    mut lowered_for: Local<f32>,
) {
    let scale = window.scale_factor();
    if *lowered_for == scale {
        return;
    }
    *lowered_for = scale;
    let tree = &mut bar.tree;
    let mut ids = vec![tree.root()];
    while let Some(id) = ids.pop() {
        ids.extend(tree.children(id));
        let baseline = match tree.element(id).kind {
            Kind::Text | Kind::TextInput => 1.0,
            // An icon's line is as tall as its size.
            Kind::Icon => 0.0,
            _ => continue,
        };
        let layout = if (BOTTOM * scale).fract() == 0.0 {
            0.0
        } else {
            1.0
        };
        let top = Some(ui::Length::Px((baseline + layout) / scale));
        change(tree, id, |e| e.top = top);
    }
}

/// Runs the line along the address's bottom edge while a Place loads. Loading has no known total,
/// so it shows no progress.
fn move_line(
    time: Res<Time>,
    bar: Single<(&UiRoot, &Drawn), With<TopBar>>,
    status: Res<Status>,
    mut transforms: Query<&mut UiTransform>,
) {
    if status.loading.is_none() {
        return;
    }
    let (ui, drawn) = *bar;
    let line = drawn.entity(find(&ui.tree, "line_moving"));
    if let Some(mut line) = line.and_then(|e| transforms.get_mut(e).ok()) {
        // The line is 30% of its track, so it has 70/30 of its own width to go.
        let along = 0.5 - 0.5 * (time.elapsed_secs() * 3.0).cos();
        line.translation.x = percent(along * 70.0 / 0.3);
    }
}

/// Starts each Place's page below the bar, with the page's background behind the bar.
fn make_room(mut pages: Query<&mut Node, (With<UiRoot>, Without<Pieces>)>) {
    for mut page in &mut pages {
        if page.padding.top != px(HEIGHT) {
            page.padding.top = px(HEIGHT);
        }
    }
}

/// Tells whether a point is on one of the UI's floating pieces.
#[derive(SystemParam)]
pub struct Over<'w, 's> {
    roots: Query<'w, 's, (&'static UiRoot, &'static Drawn, &'static Pieces)>,
    nodes: Query<'w, 's, (&'static ComputedNode, &'static UiGlobalTransform)>,
}

impl Over<'_, '_> {
    /// `point` is in the window's logical pixels.
    pub fn piece(&self, window: &Window, point: Vec2) -> bool {
        let point = point * window.scale_factor();
        self.roots
            .iter()
            .any(|(_, drawn, pieces)| pieces.0.iter().any(|&id| self.on(drawn, id, point)))
    }

    /// Whether the point is on something in the pieces that takes presses, disabled or not.
    pub fn control(&self, window: &Window, point: Vec2) -> bool {
        let point = point * window.scale_factor();
        self.roots.iter().any(|(ui, drawn, pieces)| {
            let mut ids = pieces.0.clone();
            while let Some(id) = ids.pop() {
                let element = ui.tree.element(id);
                if (element.pressable() || element.focusable()) && self.on(drawn, id, point) {
                    return true;
                }
                ids.extend(ui.tree.children(id));
            }
            false
        })
    }

    /// `point` is in the window's physical pixels.
    fn on(&self, drawn: &Drawn, id: Id, point: Vec2) -> bool {
        drawn
            .entity(id)
            .and_then(|e| self.nodes.get(e).ok())
            .is_some_and(|(node, transform)| node.contains_point(*transform, point))
    }
}

#[cfg(test)]
mod tests {
    use bevy::input::ButtonState;
    use bevy::input::keyboard::{Key, KeyboardInput};
    use bevy::input_focus::FocusCause;

    use super::*;
    use crate::mcp::tests::{call, load, mcp_app};

    #[test]
    fn the_arrow_keys_pick_the_suggestion_enter_goes_to() {
        let (mut app, port) = mcp_app();
        load(&mut app, port, "meadow");
        load(&mut app, port, "ui-test");
        let mut bars = app
            .world_mut()
            .query_filtered::<(&UiRoot, &Drawn, &Suggestions), With<TopBar>>();
        let (ui, drawn, _) = bars.single(app.world()).unwrap();
        let address = drawn.entity(find(&ui.tree, "address")).unwrap();
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(address, FocusCause::Navigated);
        let mut after = |typed: &str, keys: &[Key]| {
            let typed = rmcp::serde_json::json!({ "text": typed });
            call(&mut app, port, "type_text", typed);
            app.update();
            for key in keys {
                app.world_mut().write_message(KeyboardInput {
                    key_code: KeyCode::Unidentified(
                        bevy::input::keyboard::NativeKeyCode::Unidentified,
                    ),
                    logical_key: key.clone(),
                    state: ButtonState::Pressed,
                    text: None,
                    repeat: false,
                    window: Entity::PLACEHOLDER,
                });
                app.update();
            }
            let list = bars.single(app.world()).unwrap().2;
            assert_eq!(list.shown.len(), 2);
            list.picked
        };
        let (up, down) = (Key::ArrowUp, Key::ArrowDown);
        assert_eq!(after("e", &[]), Some(0));
        assert_eq!(after("me", std::slice::from_ref(&down)), Some(1));
        assert_eq!(after("e", &[down.clone(), down.clone()]), Some(0));
        assert_eq!(after("me", std::slice::from_ref(&up)), Some(1));
        assert_eq!(after("/", &[]), None);
        assert_eq!(after("places/", std::slice::from_ref(&up)), Some(1));
        assert_eq!(after("/", &[down, up]), None);
    }

    #[test]
    fn enter_goes_there_and_shift_opens_a_portal_unless_a_setting_swaps_them() {
        #[derive(Resource, Default)]
        struct Opened(usize);
        let (mut app, port) = mcp_app();
        app.init_resource::<Opened>().add_systems(
            Last,
            |mut asked: MessageReader<OpenPortal>, mut opened: ResMut<Opened>| {
                opened.0 += asked.read().count();
            },
        );
        // Whether Enter goes, and whether it opens a Portal.
        let mut entered = |place: &str, swapped: bool, shift: bool| {
            load(&mut app, port, place);
            app.insert_resource(EnterOpens(swapped));
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.release_all();
            if shift {
                keys.press(KeyCode::ShiftLeft);
            }
            let mut bars = app
                .world_mut()
                .query_filtered::<(&UiRoot, &Drawn), With<TopBar>>();
            let (ui, drawn) = bars.single(app.world()).unwrap();
            let address = drawn.entity(find(&ui.tree, "address")).unwrap();
            let mut focus = app.world_mut().resource_mut::<InputFocus>();
            focus.set(address, FocusCause::Navigated);
            app.insert_resource(Opened(0));
            let typed = rmcp::serde_json::json!({ "text": "/nowhere", "submit": true });
            call(&mut app, port, "type_text", typed);
            let status = app.world().resource::<Status>();
            let went = status.loading.is_some() || status.failed.is_some();
            (went, app.world().resource::<Opened>().0 == 1)
        };
        let (go, open, neither) = ((true, false), (false, true), (false, false));
        assert_eq!(entered("meadow", false, false), go);
        assert_eq!(entered("meadow", false, true), open);
        assert_eq!(entered("meadow", true, false), open);
        assert_eq!(entered("meadow", true, true), go);
        // No Portal can open in a Place with only a UI.
        assert_eq!(entered("ui-test", false, true), neither);
        assert_eq!(entered("ui-test", true, false), go);
        assert_eq!(entered("ui-test", true, true), go);
    }

    #[test]
    fn the_bars_file_reads_with_each_element_it_needs() {
        super::read();
    }

    #[test]
    fn enter_picks_the_first_suggestion_unless_an_address_is_typed() {
        assert!(picks_first("mea"));
        for address in ["place://a.com", "a.com", "places/meadow", "../meadow", ""] {
            assert!(!picks_first(address), "{address}");
        }
    }
}
