use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use place::{Address, Text};
use ui::{
    Align, Direction, DrawUi, Drawn, Element, Event, EventKind, Font, IconName, Id, Kind, Length,
    Signal, Space, TextSize, Tree, UiRoot,
};

use crate::bookmarks::Bookmarks;
use crate::choices::{self, Card, Choices};
use crate::history::Named;
use crate::nav::{self, To, Visit, change, find};
use crate::recents::{Frames, add_picture};
use crate::reorder::{Reorder, Shown, Spot};
use crate::sheets::{self, OpenSheet, Sheet};
use crate::suggestions::{ADDRESS, LONGEST_NAME, short};

/// All bookmarks, on a sheet drawn by the UI system from `bookmarks_screen.cml`.
pub struct BookmarksScreenPlugin;

impl Plugin for BookmarksScreenPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Bookmarks>()
            .add_systems(Startup, spawn)
            .add_systems(Update, act.before(nav::act))
            // Rows go only once everything that looks up a pressed element has.
            .add_systems(PostUpdate, show.before(DrawUi));
    }
}

/// The least width of a sheet with two columns, in logical pixels.
const TWO_COLUMNS: f32 = 820.0;
const ROW: f32 = 56.0;
const PICTURE: Vec2 = Vec2::new(33.0, 44.0);
/// A longer address is cut short, in characters.
const LONGEST_ADDRESS: usize = 34;

#[derive(Component)]
pub struct BookmarksScreen {
    columns: [Column; 2],
}

struct Column {
    column: Id,
    items: Signal<Vec<Named>>,
}

fn spawn(mut commands: Commands) {
    let mut tree = nav::read("bookmarks_screen.cml", include_str!("bookmarks_screen.cml"));
    choices::fill(&mut tree);
    for (id, text) in [
        ("title", Text::bookmarks_title),
        ("none_text", Text::no_bookmarks),
    ] {
        let id = find(&tree, id);
        tree.update(id, |e| e.text = text.get().into());
    }
    nav::set_tooltips(&mut tree, &[("done", Text::close_settings)]);
    let columns = ["left", "right"].map(|id| {
        let column = find(&tree, id);
        let items = tree.signal(Vec::new());
        tree.list(column, items, Named::line, add_row);
        Column { column, items }
    });
    let reorder = Reorder::scrolling(find(&tree, "all"));
    commands.spawn((
        sheets::root("Bookmarks", Sheet::Bookmarks, tree),
        BookmarksScreen { columns },
        Frames::default(),
        Choices::default(),
        Shown::default(),
        reorder,
    ));
}

/// Adds a row, whose children are what's pressed to go there, with the picture first in it, and
/// the button that removes it.
fn add_row(tree: &mut Tree, column: Id, bookmark: &Named) -> Id {
    let across = Element {
        direction: Some(Direction::Horizontal),
        align: Some(Align::Center),
        ..Element::new(Kind::Box)
    };
    let press = Element {
        pressable: true,
        focusable: true,
        quiet: true,
        ..across.clone()
    };
    let row = tree.append(
        column,
        Element {
            gap: Some(Space::Xs),
            ..across
        },
    );
    let address = bookmark.address.to_string();
    let take = tree.append(
        row,
        Element {
            tooltip: address.clone(),
            draggable: true,
            grow: true,
            height: Some(Length::Px(ROW)),
            padding: Some(Space::Px((ROW - PICTURE.y) / 2.0)),
            gap: Some(Space::M),
            radius: Some(Space::Px(14.0)),
            ..press.clone()
        },
    );
    add_picture(tree, take, PICTURE);
    let words = tree.append(
        take,
        Element {
            gap: Some(Space::Xxs),
            ..Element::new(Kind::Box)
        },
    );
    tree.append(
        words,
        Element {
            text: short(&bookmark.name, LONGEST_NAME),
            bold: Some(true),
            ..Element::new(Kind::Text)
        },
    );
    tree.append(
        words,
        Element {
            text: short_start(&address, LONGEST_ADDRESS),
            color: Some(ADDRESS),
            font: Some(Font::Mono),
            font_size: Some(TextSize::S),
            ..Element::new(Kind::Text)
        },
    );
    let remove = tree.append(
        row,
        Element {
            tooltip: Text::delete_bookmark.get().into(),
            width: Some(Length::Px(32.0)),
            height: Some(Length::Px(32.0)),
            radius: Some(Space::Px(16.0)),
            justify: Some(ui::Justify::Center),
            ..press
        },
    );
    tree.append(
        remove,
        Element {
            icon: Some(IconName::Trash2),
            font_size: Some(TextSize::Px(18.0)),
            ..Element::new(Kind::Icon)
        },
    );
    row
}

/// `text` with its start cut off, as the ends of addresses are what tells them apart.
fn short_start(text: &str, longest: usize) -> String {
    match text.chars().count().checked_sub(longest) {
        Some(over @ 1..) => format!("…{}", text.chars().skip(over).collect::<String>()),
        _ => text.into(),
    }
}

impl BookmarksScreen {
    /// Each bookmark's elements to go there and to remove it.
    fn rows<'a>(&self, tree: &'a Tree) -> impl Iterator<Item = (&'a Address, [Id; 2])> {
        self.columns.iter().flat_map(|c| {
            let rows = tree.children(c.column).iter().map(|row| {
                let children = tree.children(*row);
                [children[0], children[1]]
            });
            tree.get(c.items).iter().map(|b| &b.address).zip(rows)
        })
    }
}

fn act(
    mut events: MessageReader<Event>,
    screen: Single<(Entity, &UiRoot, &Drawn, &BookmarksScreen, &mut Choices)>,
    mut focus: ResMut<InputFocus>,
    mut bookmarks: ResMut<Bookmarks>,
    mut visit: MessageWriter<Visit>,
) {
    let (root, ui, drawn, screen, mut choices) = screen.into_inner();
    for event in events.read().filter(|e| e.root == root) {
        for (address, [take, remove]) in screen.rows(&ui.tree) {
            let to = || To::again(address.to_string());
            match event.kind {
                EventKind::Activate if event.element == take => {
                    visit.write(Visit {
                        to: to(),
                        ask: None,
                    });
                }
                EventKind::Activate if event.element == remove => bookmarks.remove(address),
                EventKind::RightClick(at) if event.element == take => {
                    let menu = (&ui.tree, drawn, &mut *focus);
                    let card = Card::Bookmark(address.clone());
                    choices.open(to(), at, false, Some(card), menu);
                }
                _ => {}
            }
        }
    }
}

fn show(
    screen: Single<(&mut UiRoot, &BookmarksScreen, &mut Frames, &mut Shown)>,
    open: Res<OpenSheet>,
    bookmarks: Res<Bookmarks>,
) {
    if !open.is(Sheet::Bookmarks) {
        return;
    }
    let (mut ui, screen, mut frames, mut shown) = screen.into_inner();
    let tree = &mut ui.tree;
    let width = tree.element(find(tree, "sheet")).width;
    let two = !matches!(width, Some(Length::Px(width)) if width < TWO_COLUMNS);
    let list = bookmarks.list();
    for (at, column) in screen.columns.iter().enumerate() {
        let items: Vec<_> = match two {
            true => list.iter().skip(at).step_by(2).cloned().collect(),
            false if at == 0 => list.to_vec(),
            false => Vec::new(),
        };
        if *tree.get(column.items) != items {
            tree.set(column.items, items);
        }
        change(tree, column.column, |e| e.hidden = at == 1 && !two);
    }
    let none = list.is_empty();
    for (id, hidden) in [("none", !none), ("all", none)] {
        let id = find(tree, id);
        change(tree, id, |e| e.hidden = hidden);
    }
    let rows = screen.rows(tree);
    frames.0 = rows
        .map(|(address, [take, _])| (tree.children(take)[0], address.clone()))
        .collect();
    let rows = screen.rows(tree).map(|(address, [take, _])| Spot {
        take,
        moves: tree.parent(take).expect("a row"),
        address: address.clone(),
    });
    shown.0 = rows.collect();
    shown
        .0
        .sort_by_key(|spot| bookmarks.position(&spot.address));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::FramePlugin;
    use crate::history::HistoryPlugin;
    use crate::places::Status;
    use crate::places::tests::{add_walking, app_with, current, example, run_until_loaded, travel};
    use crate::sheets::SheetsPlugin;
    use crate::top_bar::TopBarPlugin;

    /// An app in the Meadow with the sheet open, and bookmarks to it and Home.
    fn opened() -> App {
        let mut app = app_with(|app| {
            add_walking(app);
            app.add_plugins((HistoryPlugin, TopBarPlugin, FramePlugin, SheetsPlugin));
        });
        travel(&mut app, &example("meadow"));
        for place in ["", "meadow"] {
            let address = Address::parse(&example(place)).unwrap();
            app.world_mut()
                .resource_mut::<Bookmarks>()
                .add(&address, place);
        }
        app.world_mut().resource_mut::<OpenSheet>().0 = Some(Sheet::Bookmarks);
        (0..2).for_each(|_| app.update());
        app
    }

    fn press(app: &mut App, bookmark: &str, button: usize) {
        let mut screens = app
            .world_mut()
            .query::<(Entity, &UiRoot, &BookmarksScreen)>();
        let (root, ui, screen) = screens.single(app.world()).unwrap();
        let (_, buttons) = (screen.rows(&ui.tree))
            .find(|(address, _)| address.to_string() == example(bookmark))
            .unwrap();
        let element = buttons[button];
        app.world_mut().write_message(Event {
            root,
            element,
            kind: EventKind::Activate,
        });
        app.update();
    }

    fn open(app: &App) -> Option<Sheet> {
        app.world().resource::<OpenSheet>().0
    }

    #[test]
    fn pressing_a_bookmark_goes_there_and_closes_it() {
        let mut app = opened();
        press(&mut app, "", 0);
        run_until_loaded(&mut app, "a bookmark");
        assert_eq!(current(&app), example(""));
        assert_eq!(open(&app), None);
    }

    #[test]
    fn removing_a_bookmark_keeps_it_open() {
        let mut app = opened();
        press(&mut app, "", 1);
        let left = app.world().resource::<Bookmarks>().list();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].address.to_string(), example("meadow"));
        assert_eq!(open(&app), Some(Sheet::Bookmarks));
        assert_eq!(app.world().resource::<Status>().loading, None);
    }

    #[test]
    fn going_elsewhere_closes_it_and_settings_take_its_place() {
        let mut app = opened();
        app.world_mut()
            .resource_mut::<OpenSheet>()
            .toggle(Sheet::Settings);
        assert_eq!(open(&app), Some(Sheet::Settings));
        app.world_mut().resource_mut::<OpenSheet>().0 = Some(Sheet::Bookmarks);
        travel(&mut app, &example(""));
        assert_eq!(open(&app), None);
    }
}
