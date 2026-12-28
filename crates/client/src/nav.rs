use bevy::input_focus::{FocusCause, InputFocus};
use bevy::prelude::*;
use bevy::text::EditableText;
use bevy::ui::ComputedUiRenderTargetInfo;
use place::{Address, Text};
use ui::{
    Color as Token, Drawn, Element, Event, EventKind, IconName, Id, Length, Tree, UiRoot, Value,
};

use crate::added_portals::OpenPortal;
use crate::history::History;
use crate::places::{Status, Stop, Travel};
use crate::portals::PlaceNames;
use crate::recents::{self, Recents};
use crate::settings::{EnterOpens, Home};
use crate::suggestions::{ADDRESS, Ask, LONGEST_NAME, Suggestion, Suggestions, pick, short};

/// The ways to go somewhere that the top bar and the Escape menu share: back, forward and Home,
/// the address with what it drops down, and recent Places.
pub struct NavPlugin;

impl Plugin for NavPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<OpenPortal>()
            .init_resource::<Home>()
            .init_resource::<EnterOpens>()
            .add_plugins(recents::RecentsPlugin)
            .init_resource::<WasFocused>()
            .add_systems(Update, (leave_input, pick, act, show, move_line).chain())
            .add_systems(Last, note_focus);
    }
}

/// What had focus at the end of the last frame.
#[derive(Resource, Default)]
struct WasFocused(Option<Entity>);

fn note_focus(
    focus: Res<InputFocus>,
    mut was: ResMut<WasFocused>,
    mut navs: Query<(&Drawn, &mut Nav, &Suggestions, &Recents)>,
) {
    was.0 = focus.get();
    for (drawn, mut nav, list, recents) in &mut navs {
        nav.was_open = nav.choosing.is_some() || nav.focused(list, recents, drawn, &focus);
    }
}

/// Escape in a text input only ends typing, and an address's error with it. Bevy takes the input's
/// focus before any system sees the key.
fn leave_input(
    was: Res<WasFocused>,
    inputs: Query<(), With<EditableText>>,
    navs: Query<(&Drawn, &Suggestions), With<Nav>>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut focus: ResMut<InputFocus>,
    mut status: ResMut<Status>,
) {
    let Some(input) = was.0.filter(|&was| inputs.contains(was)) else {
        return;
    };
    if !keys.just_pressed(KeyCode::Escape) {
        return;
    }
    keys.clear_just_pressed(KeyCode::Escape);
    focus.clear();
    if navs.iter().any(|(drawn, list)| list.is_input(drawn, input)) {
        status.clear_problems();
    }
}

/// On each root that has them.
#[derive(Component)]
pub struct Nav {
    /// Whether the card that says why a load failed is open.
    card: bool,
    /// What was typed since the address took focus.
    typed: Option<String>,
    /// Whether the recent Places drop down from the address, rather than always showing.
    drops_recents: bool,
    /// How many of the address's characters fit in a suggestion without a name.
    longest_address: usize,
    choosing: Option<Choosing>,
    /// Whether the address or a right-clicked Place's menu was in use at the end of the last frame.
    pub was_open: bool,
}

/// A right-clicked Place, with a menu of what to do with it, open while that has focus.
struct Choosing {
    address: String,
    /// Where it was clicked, in the window's logical pixels.
    at: Vec2,
    /// Whether it's in what the address drops down, which then stays open.
    dropped: bool,
}

/// The menu's size, in logical pixels.
const CHOICES: Vec2 = Vec2::new(220.0, 82.0);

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

/// Reads one of the app's own files, with the pieces that several of them share in place of their
/// names.
pub fn read(path: &str, text: &str) -> Tree {
    let text = [
        ("{steps}", include_str!("steps.cml")),
        ("{address}", include_str!("address.cml")),
        ("{window_buttons}", include_str!("window_buttons.cml")),
        ("{choices}", include_str!("choices.cml")),
    ]
    .iter()
    .fold(text.to_string(), |text, (name, piece)| {
        text.replace(name, piece)
    });
    ui::read(path, &text).unwrap_or_else(|e| panic!("{path} doesn't read: {e:?}"))
}

pub fn set_tooltips(tree: &mut Tree, tooltips: &[(&str, Text)]) {
    for (id, text) in tooltips {
        let id = find(tree, id);
        tree.update(id, |e| e.tooltip = text.get().into());
    }
}

impl Nav {
    /// Adds what the pieces in `tree` need. The recent Places go in the element `cards`, each
    /// `width` wide, in logical pixels.
    pub fn add(
        tree: &mut Tree,
        cards: &str,
        width: f32,
        on_sheet: bool,
        drops_recents: bool,
        longest_address: usize,
    ) -> (Nav, Suggestions, Recents) {
        set_tooltips(
            tree,
            &[
                ("back", Text::back),
                ("forward", Text::forward),
                ("home", Text::home),
                ("why", Text::why_failed),
            ],
        );
        for (id, text) in [
            ("again_text", Text::try_again),
            ("choose_go_text", Text::go_there),
            ("choose_open_text", Text::open_portal),
        ] {
            let id = find(tree, id);
            tree.update(id, |e| e.text = text.get().into());
        }
        let list = ["address", "suggestions", "suggested"];
        let list = Suggestions::add(tree, list, 44.0);
        let recents = Recents::add(tree, cards, width, on_sheet);
        let nav = Nav {
            card: false,
            typed: None,
            drops_recents,
            longest_address,
            choosing: None,
            was_open: false,
        };
        (nav, list, recents)
    }

    /// Whether the address or what it drops down has focus.
    fn focused(
        &self,
        list: &Suggestions,
        recents: &Recents,
        drawn: &Drawn,
        focus: &InputFocus,
    ) -> bool {
        list.focused(drawn, focus)
            || (self.drops_recents && recents.focused(drawn, focus))
            || self.choosing.as_ref().is_some_and(|c| c.dropped)
    }
}

impl EnterOpens {
    /// What Enter does, and what it does with Shift.
    fn asks(self) -> [Ask; 2] {
        match self.0 {
            true => [Ask::Open, Ask::Go],
            false => [Ask::Go, Ask::Open],
        }
    }

    /// Whether going Home opens a Portal to it. When the player is there, it loads Home again.
    pub fn opens_home(self, status: &Status) -> bool {
        self.0 && can_open(status)
    }
}

/// Whether Portals can be opened in the current Place: only in one with a scene.
fn can_open(status: &Status) -> bool {
    (status.current.as_ref()).is_some_and(|c| c.manifest.scene.is_some())
}

/// Whether an address is where the player already is. One with another fragment isn't.
fn is_here(status: &Status, address: &str) -> bool {
    let (Some(current), Ok(to)) = (&status.current, Address::parse(address)) else {
        return false;
    };
    to == current.address || to == current.address.without_fragment()
}

/// Does what's pressed or typed asks for.
pub fn act(
    mut events: MessageReader<Event>,
    mut navs: Query<(
        Entity,
        &UiRoot,
        &Drawn,
        &mut Nav,
        &mut Suggestions,
        &Recents,
    )>,
    mut status: ResMut<Status>,
    history: Res<History>,
    home: Res<Home>,
    enter: Res<EnterOpens>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut focus: ResMut<InputFocus>,
    mut travel: MessageWriter<Travel>,
    mut open: MessageWriter<OpenPortal>,
    mut stop: MessageWriter<Stop>,
) {
    let step = |entry: Option<usize>| {
        let entry = entry?;
        Some(Travel::step(&history.get(entry)?.address, entry))
    };
    let mut go = None;
    let mut portal = None;
    let mut entered = None;
    let mut to_home = false;
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    for event in events.read() {
        let Ok((_, ui, drawn, mut nav, mut list, recents)) = navs.get_mut(event.root) else {
            continue;
        };
        let id = ui.tree.element(event.element).id.as_str();
        match &event.kind {
            EventKind::Change(value) if id == "address" => {
                list.pick_first(picks_first(value.text()));
                nav.typed = Some(value.text().into());
            }
            EventKind::Submit(text) if id == "address" => {
                entered = Some((list.picked().unwrap_or(text).to_string(), None));
            }
            EventKind::RightClick(at) => {
                let suggested = list.pressed(event.element).map(String::from);
                let dropped = suggested.is_some() || nav.drops_recents;
                let recent = || recents.pressed(event.element).map(Address::to_string);
                if let Some(address) = suggested.or_else(recent) {
                    nav.choosing = Some(Choosing {
                        address,
                        at: *at,
                        dropped,
                    });
                    if let Some(first) = drawn.entity(find(&ui.tree, "choose_go")) {
                        focus.set(first, FocusCause::Navigated);
                    }
                }
            }
            EventKind::Activate => match id {
                "back" => go = step(history.back()),
                "forward" => go = step(history.forward()),
                "home" => {
                    to_home = true;
                    entered = Some((home.0.clone(), None));
                }
                "reload" if status.loading.is_some() => _ = stop.write(Stop),
                "again" if status.no_room.is_some() => portal = status.no_room.clone(),
                "reload" | "again" => {
                    let current = status.current.as_ref().map(|c| c.address.to_string());
                    let missed = status.failed.clone().or(status.stopped.clone());
                    go = missed.or(current).map(Travel::to);
                }
                "why" => nav.card = !nav.card,
                "choose_go" | "choose_open" => {
                    let ask = match id {
                        "choose_go" => Ask::Go,
                        _ => Ask::Open,
                    };
                    entered = nav.choosing.take().map(|c| (c.address, Some(ask)));
                }
                _ => {
                    let pressed = event.element;
                    let suggested = list.pressed(pressed).map(String::from);
                    let recent = || recents.pressed(pressed).map(Address::to_string);
                    let to = suggested.or_else(recent);
                    entered = to.map(|to| (to, None)).or(entered);
                }
            },
            _ => {}
        }
    }
    if let Some((to, ask)) = entered {
        if !to_home && is_here(&status, &to) {
            status.clear_problems();
            stop.write(Stop);
            focus.clear();
            return;
        }
        match ask.unwrap_or(enter.asks()[usize::from(shift)]) {
            Ask::Open if can_open(&status) => portal = Some(to),
            Ask::Open if shift => {}
            _ => go = Some(Travel::to(to)),
        }
    }
    if go.is_some() || portal.is_some() {
        travel.write_batch(go);
        open.write_batch(portal.map(OpenPortal));
        for (_, _, _, mut nav, ..) in &mut navs {
            nav.card = false;
        }
        focus.clear();
        return;
    }
    let focused = navs.iter().any(|(_, _, drawn, nav, list, recents)| {
        nav.choosing.is_some() || nav.focused(list, recents, drawn, &focus)
    });
    if focused && keys.just_pressed(KeyCode::Escape) {
        focus.clear();
        status.clear_problems();
        keys.clear_just_pressed(KeyCode::Escape);
    }
}

/// Whether Enter goes to the first suggestion: when what's typed isn't clearly an address.
fn picks_first(typed: &str) -> bool {
    !typed.is_empty() && !typed.contains(['/', ':', '.', '\\'])
}

/// The current Place's Portals, then recent Places, whose name or address has what's typed in it.
fn suggest(
    typed: &str,
    longest_address: usize,
    status: &Status,
    history: &History,
    names: &PlaceNames,
) -> Vec<Suggestion> {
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
            found.push(Suggestion::new(name, address, shown, longest_address, icon));
        }
    };
    if let Some(current) = &status.current {
        for portal in &current.manifest.portals {
            let Ok(address) = current.address.resolve(&portal.target) else {
                continue;
            };
            let known = names.get(&address.without_fragment());
            let name = portal.label.as_deref().or(known);
            add(name.unwrap_or(&portal.target), &address, IconName::Locate);
        }
    }
    for entry in history.recent() {
        add(&entry.name, &entry.address, IconName::Clock);
    }
    found
}

fn show(
    mut navs: Query<(
        &mut UiRoot,
        &Drawn,
        &mut Nav,
        &mut Suggestions,
        &mut Recents,
        &ComputedUiRenderTargetInfo,
    )>,
    status: Res<Status>,
    history: Res<History>,
    names: Res<PlaceNames>,
    enter: Res<EnterOpens>,
    focus: Res<InputFocus>,
) {
    for (mut ui, drawn, mut nav, mut list, mut recents, target) in &mut navs {
        let nav = &mut *nav;
        let chooses = ["choose_go", "choose_open"].iter().any(|id| {
            let choice = drawn.entity(find(&ui.tree, id));
            choice.is_some() && choice == focus.get()
        });
        if !chooses {
            nav.choosing = None;
        }
        let focused = nav.focused(&list, &recents, drawn, &focus);
        if !focused {
            nav.typed = None;
        }
        let typed = nav.typed.as_deref().unwrap_or_default();
        let suggested = match typed {
            "" => Vec::new(),
            typed => suggest(typed, nav.longest_address, &status, &history, &names),
        };
        let no_room = status.no_room.is_some();
        if status.error.is_none() && !no_room {
            nav.card = false;
        } else if status.is_changed() && (status.current.is_none() || no_room) {
            // There's nothing else to see, or nothing else says why no Portal opened.
            nav.card = true;
        }
        let not_loaded = status.failed.is_some() && !focused;
        let failed = not_loaded || (no_room && !focused);
        let loading = status.loading.is_some();
        let can_open = can_open(&status);
        let asks = match (enter.asks(), can_open) {
            ([Ask::Open, go], false) => [go, go],
            (asks, _) => asks,
        };

        let tree = &mut ui.tree;
        let any_recent = recents.show(tree, &status, &history);
        let drops = nav.drops_recents && focused && typed.is_empty() && any_recent;
        let mut set = |id: &str, to: &dyn Fn(&mut Element)| {
            let id = find(tree, id);
            change(tree, id, to);
        };
        set("recents", &|e| e.hidden = !drops);
        set("choices", &|e| {
            e.hidden = nav.choosing.is_none();
            if let Some(choosing) = &nav.choosing {
                let at = choosing
                    .at
                    .min(target.logical_size() - CHOICES)
                    .max(Vec2::ZERO);
                (e.left, e.top) = (Some(Length::Px(at.x)), Some(Length::Px(at.y)));
            }
        });
        set("choose_open", &|e| {
            e.disabled = !can_open;
            e.color = (!can_open).then_some(Token::Muted);
        });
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
            .or(status.stopped.clone())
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
                // What the address grows down to show has an outline that goes around it too.
                (true, _) if !suggested.is_empty() || drops => None,
                (false, true) if nav.card => None,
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
        set("failed", &|e| e.hidden = !(nav.card && failed));
        set("failed_title", &|e| {
            let title = match no_room {
                true => Text::no_room,
                false => Text::load_failed,
            };
            e.text = title.get().into();
        });
        set("reason", &|e| {
            e.text = status.error.clone().unwrap_or_default();
            e.hidden = e.text.is_empty();
        });

        for (id, ask) in ["enter", "shift_enter"].into_iter().zip(asks) {
            let (icon, text) = match ask {
                Ask::Go => (IconName::ArrowRight, Text::go_there),
                Ask::Open => (IconName::Portal, Text::open_portal),
            };
            set(&format!("{id}_icon"), &|e| e.icon = Some(icon));
            set(&format!("{id}_does"), &|e| e.text = text.get().into());
        }
        set("shift_enter", &|e| e.hidden = !can_open);

        list.show(tree, suggested);
    }
}

/// Runs the line along the address's bottom edge while a Place loads. Loading has no known total,
/// so it shows no progress.
fn move_line(
    time: Res<Time>,
    navs: Query<(&UiRoot, &Drawn), With<Nav>>,
    status: Res<Status>,
    mut transforms: Query<&mut UiTransform>,
) {
    if status.loading.is_none() {
        return;
    }
    for (ui, drawn) in &navs {
        let line = drawn.entity(find(&ui.tree, "line_moving"));
        if let Some(mut line) = line.and_then(|e| transforms.get_mut(e).ok()) {
            // The line is 30% of its track, so it has 70/30 of its own width to go.
            let along = 0.5 - 0.5 * (time.elapsed_secs() * 3.0).cos();
            line.translation.x = percent(along * 70.0 / 0.3);
        }
    }
}

#[cfg(test)]
mod tests {
    use bevy::camera::NormalizedRenderTarget;
    use bevy::input::ButtonState;
    use bevy::input::keyboard::{Key, KeyboardInput};
    use bevy::picking::pointer::{Location, PointerAction, PointerButton, PointerId, PointerInput};
    use bevy::window::WindowRef;

    use bevy::window::PrimaryWindow;

    use super::*;
    use crate::mcp::tests::{call, load, mcp_app};
    use crate::top_bar::TopBar;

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
        // What's typed is in both Places' folder, wherever the project is.
        let slash = std::path::MAIN_SEPARATOR_STR;
        assert_eq!(after("e", &[]), Some(0));
        assert_eq!(after("place", std::slice::from_ref(&down)), Some(1));
        assert_eq!(after("e", &[down.clone(), down.clone()]), Some(0));
        assert_eq!(after("place", std::slice::from_ref(&up)), Some(1));
        assert_eq!(after(slash, &[]), None);
        assert_eq!(
            after(&format!("places{slash}"), std::slice::from_ref(&up)),
            Some(1)
        );
        assert_eq!(after(slash, &[down, up]), None);
    }

    /// What the top bar was asked for: whether to go somewhere, and whether to open a Portal.
    #[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
    struct Asked(bool, bool);

    const GO: Asked = Asked(true, false);
    const OPEN: Asked = Asked(false, true);
    const NEITHER: Asked = Asked(false, false);

    fn asking_app() -> (App, u16) {
        let (mut app, port) = mcp_app();
        app.init_resource::<Asked>().add_systems(
            Last,
            |mut travels: MessageReader<Travel>,
             mut opens: MessageReader<OpenPortal>,
             mut asked: ResMut<Asked>| {
                asked.0 |= travels.read().count() > 0;
                asked.1 |= opens.read().count() > 0;
            },
        );
        (app, port)
    }

    fn focus_address(app: &mut App) {
        let mut bars = app
            .world_mut()
            .query_filtered::<(&UiRoot, &Drawn), With<TopBar>>();
        let (ui, drawn) = bars.single(app.world()).unwrap();
        let address = drawn.entity(find(&ui.tree, "address")).unwrap();
        let mut focus = app.world_mut().resource_mut::<InputFocus>();
        focus.set(address, FocusCause::Navigated);
    }

    /// What's pressed on the latest recent Place's card.
    fn first_card(tree: &Tree) -> Id {
        let card = tree.children(find(tree, "recent_cards"))[0];
        tree.children(card)[0]
    }

    fn enter(app: &mut App, port: u16, typed: &str, swapped: bool, shift: bool) -> Asked {
        app.insert_resource(EnterOpens(swapped));
        let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        keys.release_all();
        if shift {
            keys.press(KeyCode::ShiftLeft);
        }
        focus_address(app);
        app.insert_resource(NEITHER);
        let typed = rmcp::serde_json::json!({ "text": typed, "submit": true });
        call(app, port, "type_text", typed);
        *app.world().resource::<Asked>()
    }

    #[test]
    fn enter_goes_there_and_shift_opens_a_portal_unless_a_setting_swaps_them() {
        let (mut app, port) = asking_app();
        let mut entered = |place: &str, swapped: bool, shift: bool| {
            load(&mut app, port, place);
            enter(&mut app, port, "/nowhere", swapped, shift)
        };
        assert_eq!(entered("meadow", false, false), GO);
        assert_eq!(entered("meadow", false, true), OPEN);
        assert_eq!(entered("meadow", true, false), OPEN);
        assert_eq!(entered("meadow", true, true), GO);
        // No Portal can open in a Place with only a UI.
        assert_eq!(entered("ui-test", false, true), NEITHER);
        assert_eq!(entered("ui-test", true, false), GO);
        assert_eq!(entered("ui-test", true, true), GO);
    }

    #[test]
    fn entering_the_current_place_does_nothing_without_another_fragment() {
        let (mut app, port) = asking_app();
        load(&mut app, port, "meadow");
        let status = app.world().resource::<Status>();
        let here = status.current.as_ref().unwrap().address.to_string();
        for swapped in [false, true] {
            assert_eq!(enter(&mut app, port, &here, swapped, false), NEITHER);
        }
        let spot = format!("{here}#spot");
        assert_eq!(enter(&mut app, port, &spot, true, false), OPEN);
        assert_eq!(enter(&mut app, port, &spot, false, false), GO);
        assert_eq!(enter(&mut app, port, &spot, false, false), NEITHER);
        assert_eq!(enter(&mut app, port, &here, false, false), NEITHER);
    }

    #[test]
    fn pressing_a_recent_place_does_what_enter_does() {
        let (mut app, port) = asking_app();
        for (swapped, asks) in [(false, GO), (true, OPEN)] {
            load(&mut app, port, "ui-test");
            load(&mut app, port, "meadow");
            app.insert_resource(EnterOpens(swapped));
            app.update();
            let mut bars = app
                .world_mut()
                .query_filtered::<(Entity, &UiRoot), With<TopBar>>();
            let (root, ui) = bars.single(app.world()).unwrap();
            let element = first_card(&ui.tree);
            app.insert_resource(NEITHER);
            app.world_mut().write_message(Event {
                root,
                element,
                kind: EventKind::Activate,
            });
            app.update();
            assert_eq!(*app.world().resource::<Asked>(), asks);
        }
    }

    /// The middle of an element of the top bar, in logical pixels.
    fn middle(app: &mut App, element: impl Fn(&Tree) -> Id) -> Vec2 {
        let mut bars = app
            .world_mut()
            .query_filtered::<(&UiRoot, &Drawn), With<TopBar>>();
        let (ui, drawn) = bars.single(app.world()).unwrap();
        let entity = drawn.entity(element(&ui.tree)).unwrap();
        let world = app.world();
        let scale = world
            .get::<ComputedNode>(entity)
            .unwrap()
            .inverse_scale_factor();
        world.get::<UiGlobalTransform>(entity).unwrap().translation * scale
    }

    fn point(app: &mut App, at: Vec2, action: PointerAction) {
        let mut windows = app
            .world_mut()
            .query_filtered::<Entity, With<PrimaryWindow>>();
        let window = windows.single(app.world()).unwrap();
        let location = Location {
            target: NormalizedRenderTarget::Window(
                WindowRef::Entity(window).normalize(None).unwrap(),
            ),
            position: at,
        };
        let input = PointerInput::new(PointerId::Mouse, location, action);
        app.world_mut().write_message(input);
        (0..2).for_each(|_| app.update());
    }

    fn click(app: &mut App, at: Vec2, button: PointerButton) {
        for action in [
            PointerAction::Move { delta: Vec2::ZERO },
            PointerAction::Press(button),
            PointerAction::Release(button),
        ] {
            point(app, at, action);
        }
    }

    #[test]
    fn right_clicking_a_recent_place_offers_both_ways_there() {
        let (mut app, port) = asking_app();
        for (choice, asks) in [("choose_go", GO), ("choose_open", OPEN)] {
            load(&mut app, port, "ui-test");
            load(&mut app, port, "meadow");
            focus_address(&mut app);
            app.insert_resource(NEITHER);
            (0..2).for_each(|_| app.update());
            let at = middle(&mut app, first_card);
            click(&mut app, at, PointerButton::Secondary);
            assert_eq!(*app.world().resource::<Asked>(), NEITHER);
            let at = middle(&mut app, |tree| find(tree, choice));
            click(&mut app, at, PointerButton::Primary);
            assert_eq!(*app.world().resource::<Asked>(), asks, "{choice}");
        }
    }

    #[test]
    fn home_does_what_enter_does_even_when_already_there() {
        let (mut app, port) = asking_app();
        app.insert_resource(Home(crate::places::tests::example("")));
        for (place, swapped, asks) in [
            ("meadow", false, GO),
            ("meadow", true, OPEN),
            ("", false, GO),
            ("", true, OPEN),
        ] {
            load(&mut app, port, place);
            app.insert_resource(EnterOpens(swapped));
            app.insert_resource(NEITHER);
            let at = middle(&mut app, |tree| find(tree, "home"));
            click(&mut app, at, PointerButton::Primary);
            assert_eq!(*app.world().resource::<Asked>(), asks, "{place:?}");
        }
    }

    #[test]
    fn hovering_a_button_for_a_moment_says_what_it_does() {
        let (mut app, _) = mcp_app();
        (0..3).for_each(|_| app.update());
        let at = middle(&mut app, |tree| find(tree, "home"));
        point(&mut app, at, PointerAction::Move { delta: Vec2::ZERO });
        (0..60).for_each(|_| app.update());
        let mut words = app.world_mut().query::<&bevy::prelude::Text>();
        assert!(words.iter(app.world()).any(|t| t.0 == Text::home.get()));
    }

    #[test]
    fn enter_picks_the_first_suggestion_unless_an_address_is_typed() {
        assert!(picks_first("mea"));
        for address in ["place://a.com", "a.com", "places/meadow", "../meadow", ""] {
            assert!(!picks_first(address), "{address}");
        }
    }
}
