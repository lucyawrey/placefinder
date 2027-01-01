use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::text::EditableText;
use bevy::ui_widgets::MenuItem;
use place::{Address, Text};
use ui::{Color as Token, Drawn, Element, Event, EventKind, IconName, Id, Tree, UiRoot, Value};

use crate::added_portals::OpenPortal;
use crate::bookmarks::Bookmarks;
use crate::choices::{self, Card, Choices, ChoicesPlugin};
use crate::history::History;
use crate::places::{Status, Stop, Travel};
use crate::portals::PlaceNames;
use crate::recents::{self, Frames, Shelves};
use crate::reorder::{Reorder, ReorderPlugin, Shown};
use crate::settings::{EnterOpens, Home};
use crate::sheets;
use crate::suggestions::{ADDRESS, Ask, LONGEST_NAME, Suggestion, Suggestions, pick, short};

/// The ways to go somewhere that the top bar and the Escape menu share: back, forward and Home,
/// the address with what it drops down, recent Places and bookmarks.
pub struct NavPlugin;

impl Plugin for NavPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<OpenPortal>()
            .add_message::<Visit>()
            .init_resource::<Bookmarks>()
            .init_resource::<Home>()
            .init_resource::<EnterOpens>()
            .add_plugins((recents::RecentsPlugin, ChoicesPlugin, ReorderPlugin))
            .init_resource::<WasFocused>()
            .add_systems(
                Update,
                (
                    leave_input.before(sheets::close),
                    pick,
                    act,
                    show,
                    move_line,
                )
                    .chain(),
            )
            .add_systems(Last, note_focus);
    }
}

/// Asks to go somewhere or open a Portal to it, or without an `ask`, what Enter would do.
#[derive(Message)]
pub struct Visit {
    pub to: To,
    pub ask: Option<Ask>,
}

/// What had focus at the end of the last frame.
#[derive(Resource, Default)]
struct WasFocused(Option<Entity>);

fn note_focus(
    focus: Res<InputFocus>,
    mut was: ResMut<WasFocused>,
    mut navs: Query<(&UiRoot, &Drawn, &mut Nav, &Suggestions, &Shelves, &Choices)>,
) {
    was.0 = focus.get();
    for (ui, drawn, mut nav, list, shelves, choices) in &mut navs {
        nav.was_open =
            choices.0.is_some() || nav.focused(list, shelves, choices, &ui.tree, drawn, &focus);
    }
}

/// On a text input that Escape doesn't only end typing in, but closes the sheet it's on.
#[derive(Component)]
pub struct EscapeCloses;

/// Escape in a text input only ends typing, and an address's error with it, and in a select's list
/// only closes the list. Bevy takes their focus before any system sees the key.
fn leave_input(
    was: Res<WasFocused>,
    inputs: Query<(), (With<EditableText>, Without<EscapeCloses>)>,
    items: Query<(), With<MenuItem>>,
    navs: Query<(&Drawn, &Suggestions), With<Nav>>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut focus: ResMut<InputFocus>,
    mut status: ResMut<Status>,
) {
    if !keys.just_pressed(KeyCode::Escape) {
        return;
    }
    if was.0.is_some_and(|was| items.contains(was)) {
        keys.clear_just_pressed(KeyCode::Escape);
    }
    let Some(input) = was.0.filter(|&was| inputs.contains(was)) else {
        return;
    };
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
    /// Whether the shelves drop down from the address, rather than always showing.
    drops_shelves: bool,
    /// How many of the address's characters fit in a suggestion without a name.
    longest_address: usize,
    /// Whether the address or a right-clicked Place's menu was in use at the end of the last frame.
    pub was_open: bool,
}

/// Somewhere picked or typed.
#[derive(Clone)]
pub struct To {
    address: String,
    /// Whether it loads again when the player is already there.
    again: bool,
}

impl To {
    pub fn again(address: String) -> To {
        To {
            address,
            again: true,
        }
    }

    fn suggested(suggestion: &Suggestion) -> To {
        To {
            address: suggestion.address.clone(),
            again: suggestion.icon == IconName::BookmarkFilled,
        }
    }

    /// What's on a row or card that was pressed.
    fn pressed(list: &Suggestions, shelves: &Shelves, pressed: Id) -> Option<To> {
        let suggested = list.pressed(pressed).map(To::suggested);
        suggested.or_else(|| {
            let (address, again) = shelves.pressed(pressed)?;
            Some(To {
                address: address.to_string(),
                again,
            })
        })
    }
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
        ("{app_buttons}", include_str!("app_buttons.cml")),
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
    /// Adds what the pieces in `tree` need. The shelves go in the element `shelves`, with cards
    /// `width` wide, in logical pixels, and `close` headings.
    pub fn add(
        tree: &mut Tree,
        shelves: &str,
        width: f32,
        close: bool,
        drops_shelves: bool,
        longest_address: usize,
    ) -> (Nav, Suggestions, Shelves, Frames, Choices, Shown, Reorder) {
        set_tooltips(
            tree,
            &[
                ("back", Text::back),
                ("forward", Text::forward),
                ("home", Text::home),
                ("why", Text::why_failed),
            ],
        );
        choices::fill(tree);
        let again = find(tree, "again_text");
        tree.update(again, |e| e.text = Text::try_again.get().into());
        let list = ["address", "suggestions", "suggested"];
        let list = Suggestions::add(tree, list, 44.0);
        let shelves = Shelves::add(tree, shelves, width, close);
        let nav = Nav {
            card: false,
            typed: None,
            drops_shelves,
            longest_address,
            was_open: false,
        };
        (
            nav,
            list,
            shelves,
            Frames::default(),
            Choices::default(),
            Shown::default(),
            Reorder::default(),
        )
    }

    /// Whether the address or what it drops down has focus.
    fn focused(
        &self,
        list: &Suggestions,
        shelves: &Shelves,
        choices: &Choices,
        tree: &Tree,
        drawn: &Drawn,
        focus: &InputFocus,
    ) -> bool {
        list.focused(drawn, focus)
            || (self.drops_shelves && shelves.focused(tree, drawn, focus))
            || choices.0.as_ref().is_some_and(|c| c.dropped)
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
pub fn can_open(status: &Status) -> bool {
    (status.current.as_ref()).is_some_and(|c| c.manifest.scene.is_some())
}

/// Whether an address is where the player already is. One with another fragment isn't.
fn is_here(status: &Status, address: &str) -> bool {
    let (Some(current), Ok(to)) = (&status.current, Address::parse(address)) else {
        return false;
    };
    to == current.address || to == current.address.without_fragment()
}

/// Whether a Place is loading for the player, also one around them.
fn loads(status: &Status) -> bool {
    status.loading.is_some() || status.reloading.is_some()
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
        &Shelves,
        &mut Choices,
    )>,
    mut status: ResMut<Status>,
    history: Res<History>,
    mut bookmarks: ResMut<Bookmarks>,
    mut visits: MessageReader<Visit>,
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
    let mut entered = visits.read().last().map(|v| (v.to.clone(), v.ask));
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    for event in events.read() {
        let Ok((_, ui, drawn, mut nav, mut list, shelves, mut choices)) = navs.get_mut(event.root)
        else {
            continue;
        };
        let id = ui.tree.element(event.element).id.as_str();
        match &event.kind {
            EventKind::Change(value) if id == "address" => {
                list.pick_first(picks_first(value.text()));
                nav.typed = Some(value.text().into());
            }
            EventKind::Submit(text) if id == "address" => {
                let typed = || To {
                    address: text.clone(),
                    again: false,
                };
                entered = Some((list.picked().map_or_else(typed, To::suggested), None));
            }
            EventKind::RightClick(at) => {
                let dropped = list.pressed(event.element).is_some() || nav.drops_shelves;
                if let Some(to) = To::pressed(&list, shelves, event.element) {
                    let card = shelves.pressed(event.element);
                    let card = card.map(|(address, bookmark)| match bookmark {
                        true => Card::Bookmark(address.clone()),
                        false => Card::Recent(address.clone(), event.element),
                    });
                    let menu = (&ui.tree, drawn, &mut *focus);
                    choices.open(to, *at, dropped, card, menu);
                }
            }
            EventKind::Activate => match id {
                "back" => go = step(history.back()),
                "forward" => go = step(history.forward()),
                "home" => {
                    entered = Some((To::again(home.0.clone()), None));
                }
                "bookmark" => {
                    if let Some(current) = &status.current {
                        match bookmarks.has(&current.address) {
                            true => bookmarks.remove(&current.address),
                            false => bookmarks.add(&current.address, &current.manifest.name),
                        }
                    }
                }
                "reload" if loads(&status) => _ = stop.write(Stop),
                "again" if status.no_room.is_some() => portal = status.no_room.clone(),
                "reload" | "again" => {
                    let current = status.current.as_ref().map(|c| c.address.to_string());
                    let missed = status.failed.clone().or(status.stopped.clone());
                    go = missed.or(current).map(Travel::to);
                }
                "why" => nav.card = !nav.card,
                _ => {
                    let to = To::pressed(&list, shelves, event.element);
                    entered = to.map(|to| (to, None)).or(entered);
                }
            },
            _ => {}
        }
    }
    if let Some((to, ask)) = entered {
        if !to.again && is_here(&status, &to.address) {
            status.clear_problems();
            stop.write(Stop);
            focus.clear();
            return;
        }
        match ask.unwrap_or(enter.asks()[usize::from(shift)]) {
            Ask::Open if can_open(&status) => portal = Some(to.address),
            Ask::Open if shift => {}
            _ => go = Some(Travel::to(to.address)),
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
    let focused = navs
        .iter()
        .any(|(_, ui, drawn, nav, list, shelves, choices)| {
            nav.focused(list, shelves, choices, &ui.tree, drawn, &focus)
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

/// Bookmarks, then the current Place's Portals and recent Places, whose name or address has what's
/// typed in it.
fn suggest(
    typed: &str,
    longest_address: usize,
    status: &Status,
    history: &History,
    bookmarks: &Bookmarks,
    names: &PlaceNames,
) -> Vec<Suggestion> {
    let mut found: Vec<Suggestion> = Vec::new();
    let here = (status.current.as_ref()).map(|c| c.address.without_fragment().to_string());
    let mut add = |name: &str, address: &Address, icon| {
        let address_shown = match icon {
            IconName::BookmarkFilled => address.to_string(),
            _ => address.without_fragment().to_string(),
        };
        let address = address.to_string();
        // Under the current Place, only what comes after its address.
        let shown = (here.as_deref())
            .and_then(|here| address_shown.strip_prefix(here))
            .filter(|rest| rest.starts_with(['/', '#']))
            .unwrap_or(&address_shown);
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
    for bookmark in bookmarks.list() {
        add(&bookmark.name, &bookmark.address, IconName::BookmarkFilled);
    }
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

pub fn show(
    mut navs: Query<(
        &mut UiRoot,
        &Drawn,
        &mut Nav,
        &mut Suggestions,
        &mut Shelves,
        &mut Frames,
        &mut Shown,
        &Choices,
    )>,
    status: Res<Status>,
    history: Res<History>,
    bookmarks: Res<Bookmarks>,
    names: Res<PlaceNames>,
    enter: Res<EnterOpens>,
    focus: Res<InputFocus>,
) {
    for (mut ui, drawn, mut nav, mut list, mut shelves, mut frames, mut shown, choices) in &mut navs
    {
        let nav = &mut *nav;
        let focused = nav.focused(&list, &shelves, choices, &ui.tree, drawn, &focus);
        if !focused {
            nav.typed = None;
        }
        let typed = nav.typed.as_deref().unwrap_or_default();
        let suggested = match typed {
            "" => Vec::new(),
            typed => suggest(
                typed,
                nav.longest_address,
                &status,
                &history,
                &bookmarks,
                &names,
            ),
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
        shelves.show(tree, &status, &history, &bookmarks, &mut frames, &mut shown);
        let drops = nav.drops_shelves && focused && typed.is_empty();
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
        let elsewhere = loading || status.failed.is_some() || status.stopped.is_some();
        let here = current.filter(|_| !elsewhere);
        let marked = here.is_some_and(|c| bookmarks.has(&c.address));
        set("bookmark", &|e| {
            e.disabled = here.is_none();
            let text = match marked {
                true => Text::remove_bookmark,
                false => Text::add_bookmark,
            };
            e.tooltip = text.get().into();
        });
        set("bookmark_icon", &|e| {
            (e.icon, e.color) = match marked {
                true => (Some(IconName::BookmarkFilled), Some(Token::Accent)),
                false => (Some(IconName::Bookmark), None),
            };
            if here.is_none() {
                e.color = Some(Token::Muted);
            }
        });
        let loads = loads(&status);
        set("reload", &|e| {
            let text = match loads {
                true => Text::stop_loading,
                false => Text::reload,
            };
            e.tooltip = text.get().into();
        });
        set("reload_icon", &|e| {
            e.icon = Some(match loads {
                true => IconName::X,
                false => IconName::RotateCw,
            })
        });
        set("line", &|e| e.hidden = !loads);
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
pub(crate) mod tests {
    use bevy::camera::NormalizedRenderTarget;
    use bevy::input::ButtonState;
    use bevy::input::keyboard::{Key, KeyboardInput};
    use bevy::input_focus::FocusCause;
    use bevy::picking::pointer::{Location, PointerAction, PointerButton, PointerId, PointerInput};
    use bevy::window::WindowRef;

    use bevy::window::PrimaryWindow;

    use super::*;
    use crate::mcp::tests::{call, load, mcp_app};
    use crate::places::tests::example;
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

    /// The first card on a shelf: 0 for recent Places, 1 for bookmarks.
    fn card(tree: &Tree, shelf: usize) -> Id {
        let shelf = tree.children(find(tree, "recent_cards"))[shelf];
        tree.children(tree.children(shelf)[1])[0]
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
            let element = card(&ui.tree, 0);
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

    pub(crate) fn point(app: &mut App, at: Vec2, action: PointerAction) {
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

    pub(crate) fn click(app: &mut App, at: Vec2, button: PointerButton) {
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
            let at = middle(&mut app, |tree| card(tree, 0));
            click(&mut app, at, PointerButton::Secondary);
            assert_eq!(*app.world().resource::<Asked>(), NEITHER);
            let at = middle(&mut app, |tree| find(tree, choice));
            click(&mut app, at, PointerButton::Primary);
            assert_eq!(*app.world().resource::<Asked>(), asks, "{choice}");
        }
    }

    #[test]
    fn right_clicking_bookmarks_and_removes_a_place() {
        let (mut app, port) = asking_app();
        load(&mut app, port, "ui-test");
        load(&mut app, port, "meadow");
        let was = Address::parse(&example("ui-test")).unwrap();
        let offered = |app: &mut App, shelf: usize| {
            focus_address(app);
            (0..2).for_each(|_| app.update());
            let at = middle(app, |tree| card(tree, shelf));
            click(app, at, PointerButton::Secondary);
            (0..2).for_each(|_| app.update());
            ["choose_forward", "choose_bookmark", "choose_remove"]
                .map(|id| !element(app, id).hidden)
        };
        let choose = |app: &mut App, choice: &str| {
            let at = middle(app, |tree| find(tree, choice));
            click(app, at, PointerButton::Primary);
            (0..2).for_each(|_| app.update());
            assert!(element(app, "choices").hidden, "{choice}");
        };
        let kept = |app: &App| {
            let recent = app.world().resource::<History>().recent();
            let recent = recent.iter().any(|r| r.address == was);
            (recent, app.world().resource::<Bookmarks>().has(&was))
        };
        assert_eq!(offered(&mut app, 0), [false, true, true]);
        choose(&mut app, "choose_bookmark");
        assert!(
            !element(&mut app, "recents").hidden,
            "the drop-down stays open"
        );
        assert_eq!(kept(&app), (true, true));
        assert_eq!(offered(&mut app, 0), [false, false, true]);
        choose(&mut app, "choose_remove");
        assert_eq!(kept(&app), (false, true));
        assert_eq!(offered(&mut app, 1), [true, false, true]);
        choose(&mut app, "choose_remove");
        assert_eq!(kept(&app), (false, false));
    }

    fn element(app: &mut App, id: &str) -> Element {
        let mut bars = app.world_mut().query_filtered::<&UiRoot, With<TopBar>>();
        let tree = &bars.single(app.world()).unwrap().tree;
        tree.element(find(tree, id)).clone()
    }

    #[test]
    fn the_bookmark_button_is_only_for_where_the_player_is() {
        let (mut app, port) = mcp_app();
        load(&mut app, port, "meadow");
        let marked = |app: &mut App| {
            (0..2).for_each(|_| app.update());
            element(app, "bookmark_icon").icon == Some(IconName::BookmarkFilled)
        };
        assert!(!marked(&mut app));
        let at = middle(&mut app, |tree| find(tree, "bookmark"));
        click(&mut app, at, PointerButton::Primary);
        assert!(marked(&mut app));

        load(&mut app, port, "meadow#home");
        assert!(!marked(&mut app), "at another spot");
        load(&mut app, port, "meadow");
        assert!(marked(&mut app));
        click(&mut app, at, PointerButton::Primary);
        assert!(!marked(&mut app));
        assert!(app.world().resource::<Bookmarks>().list().is_empty());

        assert!(!element(&mut app, "bookmark").disabled);
        app.world_mut().resource_mut::<Status>().stopped = Some("place://a.com".into());
        app.update();
        assert!(element(&mut app, "bookmark").disabled);
    }

    #[test]
    fn a_bookmark_in_the_current_place_goes_to_its_spot() {
        let (mut app, port) = asking_app();
        load(&mut app, port, "ui-test");
        load(&mut app, port, "meadow");
        let here = Address::parse(&crate::places::tests::example("meadow")).unwrap();
        let mut bookmarks = app.world_mut().resource_mut::<Bookmarks>();
        bookmarks.add(&here, "Saved");
        // The Place's own name, and so the recent one's, doesn't have what's typed in it.
        assert_eq!(enter(&mut app, port, "save", false, false), GO);

        for right_click in [false, true] {
            load(&mut app, port, "meadow");
            focus_address(&mut app);
            app.insert_resource(NEITHER);
            (0..2).for_each(|_| app.update());
            let at = middle(&mut app, |tree| card(tree, 1));
            if right_click {
                click(&mut app, at, PointerButton::Secondary);
                let at = middle(&mut app, |tree| find(tree, "choose_go"));
                click(&mut app, at, PointerButton::Primary);
            } else {
                click(&mut app, at, PointerButton::Primary);
            }
            assert_eq!(*app.world().resource::<Asked>(), GO, "{right_click}");
        }
    }

    #[test]
    fn bookmarks_come_first_in_the_suggestions() {
        let (mut app, port) = mcp_app();
        load(&mut app, port, "");
        let saved = Address::parse("place://a.com/x#meadow").unwrap();
        let mut bookmarks = app.world_mut().resource_mut::<Bookmarks>();
        bookmarks.add(&saved, "Somewhere");
        focus_address(&mut app);
        let typed = rmcp::serde_json::json!({ "text": "meadow" });
        call(&mut app, port, "type_text", typed);
        app.update();
        let mut lists = app
            .world_mut()
            .query_filtered::<&Suggestions, With<TopBar>>();
        let shown = &lists.single(app.world()).unwrap().shown;
        assert!(shown.len() > 1, "Home has a Portal to the Meadow");
        assert_eq!(shown[0].address, saved.to_string());
    }

    #[test]
    fn a_narrow_window_shows_fewer_places_but_still_the_way_to_all_bookmarks() {
        let (mut app, port) = mcp_app();
        load(&mut app, port, "");
        for n in 0..6 {
            let address = Address::parse(&format!("place://a.com/{n}")).unwrap();
            let mut bookmarks = app.world_mut().resource_mut::<Bookmarks>();
            bookmarks.add(&address, "Somewhere");
        }
        for (width, shown) in [(1280.0, 4), (820.0, 2), (500.0, 0)] {
            let mut windows = app.world_mut().query::<&mut Window>();
            let mut window = windows.single_mut(app.world_mut()).unwrap();
            window.resolution.set(width, 720.0);
            (0..2).for_each(|_| app.update());
            let mut bars = app
                .world_mut()
                .query_filtered::<(&UiRoot, &Frames), With<TopBar>>();
            let (ui, frames) = bars.single(app.world()).unwrap();
            assert_eq!(frames.0.len(), shown, "{width}");
            assert!(!ui.tree.element(find(&ui.tree, "all_bookmarks")).hidden);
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
