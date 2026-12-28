use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::text::EditableText;
use place::{Address, Text};
use ui::{Color as Token, Drawn, Element, Event, EventKind, IconName, Id, Tree, UiRoot, Value};

use crate::added_portals::OpenPortal;
use crate::history::History;
use crate::places::{Status, Stop, Travel};
use crate::portals::PlaceNames;
use crate::recents::{self, Recents};
use crate::settings::{EnterOpens, Home};
use crate::suggestions::{
    ADDRESS, Ask, Buttons, LONGEST_NAME, Suggestion, Suggestions, pick, short,
};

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
            .add_systems(
                Last,
                |focus: Res<InputFocus>, mut was: ResMut<WasFocused>| {
                    was.0 = focus.get();
                },
            );
    }
}

/// What had focus at the end of the last frame.
#[derive(Resource, Default)]
struct WasFocused(Option<Entity>);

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
}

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
        let again = find(tree, "again_text");
        tree.update(again, |e| e.text = Text::try_again.get().into());
        let list = ["address", "suggestions", "suggested"];
        let list = Suggestions::add(tree, list, 44.0, true);
        let recents = Recents::add(tree, cards, width, drops_recents);
        let nav = Nav {
            card: false,
            typed: None,
            drops_recents,
            longest_address,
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
        list.focused(drawn, focus) || (self.drops_recents && recents.focused(drawn, focus))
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
}

/// Whether Portals can be opened in the current Place: only in one with a scene.
fn can_open(status: &Status) -> bool {
    (status.current.as_ref()).is_some_and(|c| c.manifest.scene.is_some())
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
    for event in events.read() {
        let Ok((_, ui, _, mut nav, mut list, recents)) = navs.get_mut(event.root) else {
            continue;
        };
        let id = ui.tree.element(event.element).id.as_str();
        match &event.kind {
            EventKind::Change(value) if id == "address" => {
                list.pick_first(picks_first(value.text()));
                nav.typed = Some(value.text().into());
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
                "why" => nav.card = !nav.card,
                _ => {
                    let pressed = event.element;
                    let suggested = list.pressed(pressed);
                    let suggested = suggested.map(|(to, ask)| (to.to_string(), ask));
                    match suggested.or_else(|| recents.pressed(pressed)) {
                        Some((to, Ask::Go)) => go = Some(Travel::to(to)),
                        Some((to, Ask::Open)) => portal = Some(to),
                        None => {}
                    }
                }
            },
            _ => {}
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
    let focused = (navs.iter())
        .any(|(_, _, drawn, nav, list, recents)| nav.focused(list, recents, drawn, &focus));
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
            add(name.unwrap_or(&portal.target), &address, IconName::Portal);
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
    )>,
    status: Res<Status>,
    history: Res<History>,
    names: Res<PlaceNames>,
    enter: Res<EnterOpens>,
    focus: Res<InputFocus>,
) {
    for (mut ui, drawn, mut nav, mut list, mut recents) in &mut navs {
        let nav = &mut *nav;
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
        let any_recent = recents.show(tree, &status, &history, can_open);
        let drops = nav.drops_recents && focused && typed.is_empty() && any_recent;
        let mut set = |id: &str, to: &dyn Fn(&mut Element)| {
            let id = find(tree, id);
            change(tree, id, to);
        };
        set("recents", &|e| e.hidden = !drops);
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
    use bevy::input::ButtonState;
    use bevy::input::keyboard::{Key, KeyboardInput};
    use bevy::input_focus::FocusCause;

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
    fn enter_picks_the_first_suggestion_unless_an_address_is_typed() {
        assert!(picks_first("mea"));
        for address in ["place://a.com", "a.com", "places/meadow", "../meadow", ""] {
            assert!(!picks_first(address), "{address}");
        }
    }
}
