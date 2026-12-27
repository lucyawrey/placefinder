use bevy::ecs::system::SystemParam;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::text::{EditableText, TextEdit};
use bevy::ui::UiGlobalTransform;
use bevy::window::PrimaryWindow;
use place::{Address, Text};
use ui::{
    Color as Token, Drawn, Element, Event, EventKind, Font, IconName, Id, Kind, Tree, UiRoot, Value,
};

use crate::frame::{Lights, Maximize};
use crate::history::History;
use crate::places::{Status, Stop, Travel};
use crate::player::{Mode, Player};
use crate::portals::PlaceNames;
use crate::settings::Home;
use crate::settings_screen::SettingsOpen;
use crate::theme::{ThemeFonts, green_islands};

/// The floating bar over the Place, drawn by the UI system from `top_bar.cml`.
pub struct TopBarPlugin;

impl Plugin for TopBarPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ThemeFonts>()
            .init_resource::<Home>()
            .init_resource::<SettingsOpen>()
            .add_systems(Startup, spawn)
            .add_systems(
                Update,
                (act, pick, show, lower_words, move_line, make_room).chain(),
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
    suggested: Vec<Suggestion>,
    /// The suggestion Enter goes to, instead of what's typed.
    picked: Option<usize>,
    rows: Vec<Row>,
}

#[derive(Clone, PartialEq)]
struct Suggestion {
    name: String,
    address: String,
    /// The address as it's shown.
    short: String,
    icon: IconName,
}

/// The elements that show one suggestion.
struct Row {
    row: Id,
    icon: Id,
    name: Id,
    address: Id,
}

/// Lighter than `Muted`, which is hard to read in the addresses' small, thin letters.
const ADDRESS: Token = Token::Rgb(203, 208, 196);
/// The address's piece, in logical pixels, and the most that the pieces beside it take.
const ADDRESS_WIDTH: f32 = 560.0;
const BESIDE_ADDRESS: f32 = 420.0;
const MOST_SUGGESTED: usize = 5;
/// A longer name of a Place is cut short, in characters.
const LONGEST_NAME: usize = 28;
/// How many of the address's characters fit in a suggestion without a name.
const LONGEST_ADDRESS: usize = 60;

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

fn read() -> (Tree, TopBar, Pieces) {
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
    for (id, text) in [
        ("failed_title", Text::load_failed),
        ("again_text", Text::try_again),
    ] {
        let id = find(&tree, id);
        tree.update(id, |e| e.text = text.get().into());
    }
    let buttons = find(&tree, "window_buttons");
    tree.update(buttons, |e| e.hidden = cfg!(target_os = "macos"));
    let list = find(&tree, "suggestions");
    let rows = (0..MOST_SUGGESTED)
        .map(|_| add_row(&mut tree, list))
        .collect();
    let pieces = ["left", "middle", "right", "suggestions", "failed"].map(|id| find(&tree, id));
    let bar = TopBar {
        card: false,
        typed: None,
        suggested: Vec::new(),
        picked: None,
        rows,
    };
    (tree, bar, Pieces(pieces.into()))
}

fn add_row(tree: &mut Tree, list: Id) -> Row {
    use ui::{Align, Direction, Length, Space, TextSize};
    let row = tree.append(
        list,
        Element {
            pressable: true,
            focusable: true,
            quiet: true,
            direction: Some(Direction::Horizontal),
            align: Some(Align::Center),
            gap: Some(Space::M),
            padding: Some(Space::S),
            height: Some(Length::Px(44.0)),
            radius: Some(Space::Px(14.0)),
            ..Element::new(Kind::Box)
        },
    );
    let icon = tree.append(
        row,
        Element {
            icon: Some(IconName::Clock),
            font_size: Some(TextSize::Px(18.0)),
            ..Element::new(Kind::Icon)
        },
    );
    let name = tree.append(
        row,
        Element {
            bold: Some(true),
            ..Element::new(Kind::Text)
        },
    );
    let address = tree.append(
        row,
        Element {
            color: Some(ADDRESS),
            font: Some(Font::Mono),
            font_size: Some(TextSize::S),
            ..Element::new(Kind::Text)
        },
    );
    Row {
        row,
        icon,
        name,
        address,
    }
}

fn spawn(mut commands: Commands) {
    let (tree, bar, pieces) = read();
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
        pieces,
    ));
}

/// Does what's pressed or typed asks for.
pub fn act(
    mut events: MessageReader<Event>,
    bar: Single<(Entity, &UiRoot, &Drawn, &mut TopBar)>,
    mut status: ResMut<Status>,
    history: Res<History>,
    home: Res<Home>,
    keys: Res<ButtonInput<KeyCode>>,
    mut focus: ResMut<InputFocus>,
    mut settings: ResMut<SettingsOpen>,
    mut player: Option<Single<&mut Player>>,
    mut window: Option<Single<&mut Window, With<PrimaryWindow>>>,
    mut maximize: MessageWriter<Maximize>,
    mut travel: MessageWriter<Travel>,
    mut stop: MessageWriter<Stop>,
    mut exit: MessageWriter<AppExit>,
) {
    let (root, ui, drawn, mut bar) = bar.into_inner();
    let step = |entry: Option<usize>| {
        let entry = entry?;
        Some(Travel::step(&history.get(entry)?.address, entry))
    };
    let mut go = None;
    for event in events.read().filter(|e| e.root == root) {
        let id = ui.tree.element(event.element).id.as_str();
        match &event.kind {
            EventKind::Change(value) if id == "address" => {
                bar.picked = picks_first(value.text()).then_some(0);
                bar.typed = Some(value.text().into());
            }
            EventKind::Submit(text) if id == "address" => {
                let picked = bar.picked.and_then(|at| bar.suggested.get(at));
                go = Some(Travel::to(picked.map_or(text, |s| &s.address)));
            }
            EventKind::Activate => match id {
                "back" => go = step(history.back()),
                "forward" => go = step(history.forward()),
                "home" => go = Some(Travel::to(&home.0)),
                "reload" if status.loading.is_some() => _ = stop.write(Stop),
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
                _ => {
                    let row = bar.rows.iter().position(|r| r.row == event.element);
                    let picked = row.and_then(|row| bar.suggested.get(row));
                    go = picked.map(|s| Travel::to(&s.address));
                }
            },
            _ => {}
        }
    }
    if let Some(to) = go {
        travel.write(to);
        bar.card = false;
        focus.clear();
    } else if keys.just_pressed(KeyCode::Escape) && bar.focused(ui, drawn, &focus) {
        focus.clear();
        (status.error, status.failed) = (None, None);
    }
}

/// The up and down arrows move through the suggestions, and past their ends to what's typed if
/// that's clearly an address.
fn pick(
    mut keys: MessageReader<KeyboardInput>,
    bar: Single<(&UiRoot, &Drawn, &mut TopBar)>,
    focus: Res<InputFocus>,
    mut inputs: Query<&mut EditableText>,
) {
    let (ui, drawn, mut bar) = bar.into_inner();
    let address = drawn.entity(find(&ui.tree, "address"));
    for key in keys.read().filter(|key| key.state.is_pressed()) {
        let down = match key.logical_key {
            Key::ArrowDown => true,
            Key::ArrowUp => false,
            _ => continue,
        };
        if bar.suggested.is_empty() || address.is_none() || focus.get() != address {
            continue;
        }
        let last = bar.suggested.len() - 1;
        let around = if down { 0 } else { last };
        let next = match bar.picked {
            None => Some(around),
            Some(at) if down => (at < last).then_some(at + 1),
            Some(at) => at.checked_sub(1),
        };
        let loops = bar.typed.as_deref().is_some_and(picks_first);
        bar.picked = next.or(loops.then_some(around));
        // The text input moves its caret to the start for the up arrow.
        if let Some(mut input) = address.and_then(|address| inputs.get_mut(address).ok()) {
            input.queue_edit(TextEdit::TextEnd(false));
        }
    }
}

/// Whether Enter goes to the first suggestion: when what's typed isn't clearly an address.
fn picks_first(typed: &str) -> bool {
    !typed.is_empty() && !typed.contains(['/', ':', '.', '\\'])
}

impl TopBar {
    /// Whether the address or a suggestion has focus.
    pub fn focused(&self, ui: &UiRoot, drawn: &Drawn, focus: &InputFocus) -> bool {
        let address = find(&ui.tree, "address");
        focus.get().is_some_and(|focused| {
            self.rows
                .iter()
                .map(|r| r.row)
                .chain([address])
                .any(|id| drawn.entity(id) == Some(focused))
        })
    }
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
        if matches && found.len() < MOST_SUGGESTED && found.iter().all(|s| s.address != address) {
            found.push(Suggestion {
                short: short(shown, room_for_address(name)),
                name: short(name, LONGEST_NAME),
                address,
                icon,
            });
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

/// How many of an address's characters fit beside a name, whose bold letters are wider.
fn room_for_address(name: &str) -> usize {
    LONGEST_ADDRESS - name.chars().count().min(LONGEST_NAME) * 6 / 5
}

fn short(text: &str, longest: usize) -> String {
    match text.char_indices().nth(longest) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.into(),
    }
}

fn show(
    bar: Single<(&mut UiRoot, &Drawn, &mut TopBar)>,
    status: Res<Status>,
    history: Res<History>,
    names: Res<PlaceNames>,
    player: Option<Single<&Player>>,
    lights: Res<Lights>,
    settings: Res<SettingsOpen>,
    focus: Res<InputFocus>,
    window: Single<&Window, With<PrimaryWindow>>,
) {
    let (mut ui, drawn, mut bar) = bar.into_inner();
    let focused = bar.focused(&ui, drawn, &focus);
    if !focused {
        bar.typed = None;
    }
    let suggested = match &bar.typed {
        Some(typed) if !typed.is_empty() => suggest(typed, &status, &history, &names),
        _ => Vec::new(),
    };
    if status.error.is_none() {
        bar.card = false;
    } else if status.is_changed() && status.current.is_none() {
        // There's nothing else to see.
        bar.card = true;
    }
    let failed = status.failed.is_some() && !focused;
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
    let named = current.filter(|_| !focused && !failed && !loading);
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
    set("reason", &|e| {
        e.text = status.error.clone().unwrap_or_default();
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

    set("suggestions", &|e| e.hidden = suggested.is_empty());
    for (at, row) in bar.rows.iter().enumerate() {
        let suggestion = suggested.get(at);
        let picked = bar.picked == Some(at);
        change(tree, row.row, |e| {
            e.hidden = suggestion.is_none();
            e.background = picked.then_some(Token::Raised);
        });
        if let Some(suggestion) = suggestion {
            change(tree, row.icon, |e| {
                e.icon = Some(suggestion.icon);
                e.color = Some(match picked {
                    true => Token::Accent,
                    false => Token::Muted,
                });
            });
            change(tree, row.name, |e| e.text = suggestion.name.clone());
            change(tree, row.address, |e| e.text = suggestion.short.clone());
        }
    }
    if bar.suggested != suggested {
        bar.suggested = suggested;
    }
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
    use bevy::input_focus::FocusCause;

    use super::*;
    use crate::mcp::tests::{call, load, mcp_app};

    #[test]
    fn the_arrow_keys_pick_the_suggestion_enter_goes_to() {
        let (mut app, port) = mcp_app();
        load(&mut app, port, "meadow");
        load(&mut app, port, "ui-test");
        let mut bars = app.world_mut().query::<(&UiRoot, &Drawn, &TopBar)>();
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
            let bar = bars.single(app.world()).unwrap().2;
            assert_eq!(bar.suggested.len(), 2);
            bar.picked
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
