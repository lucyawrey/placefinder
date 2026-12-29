use bevy::input::InputSystems;
use bevy::input_focus::{FocusCause, InputFocus};
use bevy::prelude::*;
use bevy::ui::ComputedUiRenderTargetInfo;
use place::{Address, Text};
use ui::{Color as Token, DrawUi, Drawn, Event, EventKind, Id, Length, Tree, UiRoot};

use crate::bookmarks::Bookmarks;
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
            .add_systems(PreUpdate, escape.after(InputSystems))
            .add_systems(Update, act.before(nav::act).before(sheets::close))
            .add_systems(Update, show.after(nav::act).before(nav::show))
            .add_systems(PostUpdate, follow_step.after(DrawUi));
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
    /// The bookmark it is, if it's one that can be moved.
    pub bookmark: Option<Address>,
    /// Whether the bookmark was just moved, and focus is about to go to where it's shown now.
    moved: bool,
}

const FIRST: &str = "choose_go";
const ITEMS: [&str; 4] = [FIRST, "choose_open", "choose_forward", "choose_back"];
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
        bookmark: Option<Address>,
        (tree, drawn, focus): (&Tree, &Drawn, &mut InputFocus),
    ) {
        self.0 = Some(Choosing {
            to,
            at,
            dropped,
            bookmark,
            moved: false,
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
                    && let Some(address) = &choosing.bookmark
                    && let Some(now) = bookmarks.position(address)
                {
                    let to = match id {
                        "choose_forward" => now.saturating_sub(1),
                        _ => now + 1,
                    };
                    bookmarks.place(address, to);
                    choosing.moved = true;
                }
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
        if choices.0.as_ref().is_some_and(|c| !focused && !c.moved) {
            choices.0 = None;
        }
        let menu = find(tree, "choices");
        let Some(choosing) = &choices.0 else {
            change(tree, menu, |e| e.hidden = true);
            continue;
        };
        let position = choosing.bookmark.as_ref().map(|b| bookmarks.position(b));
        let items = if position.is_some() { 4.0 } else { 2.0 };
        let size = Vec2::new(WIDTH, items * ITEM + AROUND);
        let at = choosing
            .at
            .min(target.logical_size() - size)
            .max(Vec2::ZERO);
        change(tree, menu, |e| {
            e.hidden = false;
            (e.left, e.top) = (Some(Length::Px(at.x)), Some(Length::Px(at.y)));
        });
        let position = position.flatten();
        let last = bookmarks.list().len().checked_sub(1);
        for (id, hidden, disabled) in [
            ("choose_open", false, !can_open),
            ("choose_forward", items < 4.0, position == Some(0)),
            ("choose_back", items < 4.0, position == last),
        ] {
            let id = find(tree, id);
            change(tree, id, |e| {
                e.hidden = hidden;
                e.disabled = disabled;
                e.color = disabled.then_some(Token::Muted);
            });
        }
    }
}

/// After a step, focus goes to where the bookmark is now, or to the address if it's no longer
/// shown.
fn follow_step(
    mut roots: Query<(&UiRoot, &Drawn, &mut Choices, &Shown)>,
    mut focus: ResMut<InputFocus>,
) {
    for (ui, drawn, mut choices, shown) in &mut roots {
        if let Some(choosing) = choices.0.take_if(|c| c.moved) {
            let card = shown
                .0
                .iter()
                .find(|s| Some(&s.address) == choosing.bookmark.as_ref());
            let to: Option<Id> = card.map(|s| s.take).or(ui.tree.find("address"));
            match to.and_then(|id| drawn.entity(id)) {
                Some(to) => focus.set(to, FocusCause::Navigated),
                None => focus.clear(),
            }
        }
    }
}
