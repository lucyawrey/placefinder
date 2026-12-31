use bevy::input::InputSystems;
use bevy::input_focus::{FocusCause, InputFocus};
use bevy::prelude::*;
use bevy::ui::ComputedUiRenderTargetInfo;
use place::{Address, Text};
use ui::{Color as Token, DrawUi, Drawn, Event, EventKind, Id, Length, Tree, UiRoot};

use crate::bookmarks::Bookmarks;
use crate::history::History;
use crate::nav::{self, To, Visit, can_open, change, find};
use crate::places::Status;
use crate::reorder::Shown;
use crate::sheets;
use crate::suggestions::Ask;

/// The menu of a right-clicked Place, from `choices.cml`.
pub struct ChoicesPlugin;

impl Plugin for ChoicesPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<Visit>()
            .init_resource::<Bookmarks>()
            .init_resource::<History>()
            .add_systems(PreUpdate, escape.after(InputSystems))
            .add_systems(Update, act.before(nav::act).before(sheets::close))
            .add_systems(Update, show.after(nav::act).before(nav::show))
            .add_systems(PostUpdate, follow_change.after(DrawUi));
    }
}

/// On each root with the menu: the Place it's for, while it's open.
#[derive(Component, Default)]
pub struct Choices(pub Option<Choosing>);

/// The menu is open while it has focus.
pub struct Choosing {
    pub to: To,
    /// Where it was clicked, in the window's logical pixels.
    pub at: Vec2,
    /// Whether it's in what the address drops down, which then stays open.
    pub dropped: bool,
    /// The bookmark or recent Place it is, if it's one of them.
    pub card: Option<Card>,
    /// Whether that was just changed, and focus is about to go to where it's shown now.
    changed: bool,
}

#[derive(Clone, PartialEq)]
pub enum Card {
    Bookmark(Address),
    /// With what was right-clicked.
    Recent(Address, Id),
}

const FIRST: &str = "choose_go";
const ITEMS: [&str; 6] = [
    FIRST,
    "choose_open",
    "choose_forward",
    "choose_back",
    "choose_bookmark",
    "choose_remove",
];
/// The menu's width, its items' height and what's around them, in logical pixels.
const WIDTH: f32 = 220.0;
const ITEM: f32 = 36.0;
const AROUND: f32 = 10.0;

pub fn fill(tree: &mut Tree) {
    let texts = [
        Text::go_there,
        Text::open_portal,
        Text::bookmark_forward,
        Text::bookmark_back,
        Text::add_bookmark,
        Text::remove_recent,
    ];
    for (id, text) in ITEMS.into_iter().zip(texts) {
        let id = find(tree, &format!("{id}_text"));
        tree.update(id, |e| e.text = text.get().into());
    }
}

impl Choices {
    pub fn open(
        &mut self,
        to: To,
        at: Vec2,
        dropped: bool,
        card: Option<Card>,
        (tree, drawn, focus): (&Tree, &Drawn, &mut InputFocus),
    ) {
        self.0 = Some(Choosing {
            to,
            at,
            dropped,
            card,
            changed: false,
        });
        if let Some(first) = drawn.entity(find(tree, FIRST)) {
            focus.set(first, FocusCause::Navigated);
        }
    }
}

/// Escape only closes the menu.
fn escape(
    choices: Query<&Choices>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut focus: ResMut<InputFocus>,
) {
    if keys.just_pressed(KeyCode::Escape) && choices.iter().any(|c| c.0.is_some()) {
        keys.clear_just_pressed(KeyCode::Escape);
        focus.clear();
    }
}

fn act(
    mut events: MessageReader<Event>,
    mut roots: Query<(&UiRoot, &mut Choices)>,
    mut bookmarks: ResMut<Bookmarks>,
    mut history: ResMut<History>,
    mut visit: MessageWriter<Visit>,
) {
    for event in events.read().filter(|e| e.kind == EventKind::Activate) {
        let Ok((ui, mut choices)) = roots.get_mut(event.root) else {
            continue;
        };
        if !ui.tree.contains(event.element) {
            continue;
        }
        let id = ui.tree.element(event.element).id.as_str();
        let ask = match id {
            "choose_go" => Ask::Go,
            "choose_open" => Ask::Open,
            "choose_forward" | "choose_back" => {
                if let Some(choosing) = &mut choices.0
                    && let Some(Card::Bookmark(address)) = &choosing.card
                    && let Some(now) = bookmarks.position(address)
                {
                    let to = match id {
                        "choose_forward" => now.saturating_sub(1),
                        _ => now + 1,
                    };
                    bookmarks.place(address, to);
                    choosing.changed = true;
                }
                continue;
            }
            "choose_bookmark" | "choose_remove" => {
                let Some(choosing) = &mut choices.0 else {
                    continue;
                };
                match &choosing.card {
                    Some(Card::Bookmark(address)) => bookmarks.remove(address),
                    Some(Card::Recent(address, _)) if id == "choose_remove" => {
                        history.forget(address)
                    }
                    Some(Card::Recent(address, _)) => {
                        let recent = history.recent().iter().find(|r| r.address == *address);
                        if let Some(recent) = recent {
                            bookmarks.add(address, &recent.name);
                        }
                    }
                    None => {}
                }
                choosing.changed = true;
                continue;
            }
            _ => continue,
        };
        visit.write_batch(choices.0.take().map(|c| Visit {
            to: c.to,
            ask: Some(ask),
        }));
    }
}

fn show(
    mut roots: Query<(
        &mut UiRoot,
        &Drawn,
        &mut Choices,
        &ComputedUiRenderTargetInfo,
    )>,
    status: Res<Status>,
    bookmarks: Res<Bookmarks>,
    focus: Res<InputFocus>,
) {
    let can_open = can_open(&status);
    for (mut ui, drawn, mut choices, target) in &mut roots {
        let tree = &mut ui.tree;
        let focused = ITEMS.iter().any(|id| {
            let item = drawn.entity(find(tree, id));
            item.is_some() && item == focus.get()
        });
        if choices.0.as_ref().is_some_and(|c| !focused && !c.changed) {
            choices.0 = None;
        }
        let menu = find(tree, "choices");
        let Some(choosing) = &choices.0 else {
            change(tree, menu, |e| e.hidden = true);
            continue;
        };
        let (moves, bookmarks_it, removes) = match &choosing.card {
            Some(Card::Bookmark(address)) => (bookmarks.position(address), false, true),
            Some(Card::Recent(address, _)) => (None, !bookmarks.has(address), true),
            None => (None, false, false),
        };
        let last = bookmarks.list().len().checked_sub(1);
        let items = [
            (FIRST, true, false),
            ("choose_open", true, !can_open),
            ("choose_forward", moves.is_some(), moves == Some(0)),
            ("choose_back", moves.is_some(), moves == last),
            ("choose_bookmark", bookmarks_it, false),
            ("choose_remove", removes, false),
        ];
        let shown = items.iter().filter(|(_, shown, _)| *shown).count();
        let size = Vec2::new(WIDTH, shown as f32 * ITEM + AROUND);
        let at = choosing
            .at
            .min(target.logical_size() - size)
            .max(Vec2::ZERO);
        change(tree, menu, |e| {
            e.hidden = false;
            (e.left, e.top) = (Some(Length::Px(at.x)), Some(Length::Px(at.y)));
        });
        let remove = find(tree, "choose_remove_text");
        change(tree, remove, |e| {
            let text = match choosing.card {
                Some(Card::Bookmark(_)) => Text::delete_bookmark,
                _ => Text::remove_recent,
            };
            e.text = text.get().into();
        });
        for (id, shown, disabled) in items {
            let id = find(tree, id);
            change(tree, id, |e| {
                e.hidden = !shown;
                e.disabled = disabled;
                e.color = disabled.then_some(Token::Muted);
            });
        }
    }
}

/// After a change, focus goes to where the bookmark is now, or to what was right-clicked for a recent
/// Place, or to the address if that's no longer shown.
fn follow_change(
    mut roots: Query<(&UiRoot, &Drawn, &mut Choices, &Shown)>,
    mut focus: ResMut<InputFocus>,
) {
    for (ui, drawn, mut choices, shown) in &mut roots {
        if let Some(choosing) = choices.0.take_if(|c| c.changed) {
            let shows = |id: &Id| !ui.tree.element(*id).hidden;
            let to = match &choosing.card {
                Some(Card::Recent(_, take)) => Some(*take).filter(shows),
                Some(Card::Bookmark(address)) => {
                    let spot = shown.0.iter().find(|s| s.address == *address);
                    spot.map(|s| s.take)
                }
                None => None,
            };
            let to = to.or(ui.tree.find("address"));
            match to.and_then(|id| drawn.entity(id)) {
                Some(to) => focus.set(to, FocusCause::Navigated),
                None => focus.clear(),
            }
        }
    }
}
