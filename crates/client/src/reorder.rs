use bevy::input::InputSystems;
use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use place::Address;
use ui::{Drawn, Event, EventKind, Id};

use crate::bookmarks::Bookmarks;
use crate::nav;
use crate::panels::Panel;
use crate::sheets;

/// Moves a bookmark that's dragged to another's spot, on the shelves and in the full list.
pub struct ReorderPlugin;

impl Plugin for ReorderPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Bookmarks>()
            .add_systems(PreUpdate, escape.after(InputSystems))
            .add_systems(Update, drag.before(nav::act).before(sheets::close));
    }
}

/// On each root with bookmarks: the ones it shows, in order from the first.
#[derive(Component, Default)]
pub struct Shown(pub Vec<Spot>);

impl Shown {
    fn order(&self) -> impl Iterator<Item = &Address> {
        self.0.iter().map(|spot| &spot.address)
    }
}

pub struct Spot {
    /// What's pressed to take it.
    pub take: Id,
    /// What moves with it.
    pub moves: Id,
    pub address: Address,
}

/// A root's drag.
#[derive(Component, Default)]
pub struct Reorder {
    /// The element its bookmarks scroll in.
    scroll: Option<Id>,
    drag: Option<Drag>,
    /// What's still held after a drag of it ended early.
    ignored: Option<Id>,
    /// What isn't where it's laid out.
    moved: Vec<Entity>,
}

impl Reorder {
    pub fn scrolling(scroll: Id) -> Reorder {
        Reorder {
            scroll: Some(scroll),
            ..default()
        }
    }

    fn end_early(&mut self) {
        self.ignored = self.drag.take().map(|drag| drag.take);
    }
}

struct Drag {
    take: Id,
    /// Which bookmark, by its place in `order`.
    from: usize,
    order: Vec<Address>,
    /// The middle of each spot, in logical pixels.
    spots: Vec<Vec2>,
    /// How far the list was scrolled at the start.
    scrolled: f32,
    pressed: Vec2,
    pointer: Vec2,
}

impl Drag {
    fn is_of(&self, shown: &Shown) -> bool {
        self.order.iter().eq(shown.order())
    }

    /// How far the bookmark has gone, and the spot it's nearest to.
    fn landing(&self, scrolled: f32) -> (Vec2, usize) {
        let moved = self.pointer - self.pressed + Vec2::Y * (scrolled - self.scrolled);
        let at = self.spots[self.from] + moved;
        let nearest = (0..self.spots.len())
            .min_by(|&a, &b| {
                let far = |spot: usize| self.spots[spot].distance_squared(at);
                far(a).total_cmp(&far(b))
            })
            .unwrap_or(self.from);
        (moved, nearest)
    }

    /// The spot the bookmark at `at` slides to, to make room at `to`.
    fn slides_to(&self, at: usize, to: usize) -> usize {
        if self.from < at && at <= to {
            at - 1
        } else if to <= at && at < self.from {
            at + 1
        } else {
            at
        }
    }
}

/// Over the bars and sheets.
const LAYER: i32 = 3;
/// How quickly the others slide aside: most of the way in a tenth of a second.
const SLIDE: f32 = 30.0;
/// How near the list's edge it scrolls, in logical pixels, and how fast, in those a second.
const EDGE: f32 = 40.0;
const SCROLL: f32 = 500.0;

/// Escape only ends a drag, and puts the bookmark back.
fn escape(mut roots: Query<&mut Reorder>, mut keys: ResMut<ButtonInput<KeyCode>>) {
    for mut reorder in &mut roots {
        if reorder.drag.is_some() && keys.just_pressed(KeyCode::Escape) {
            keys.clear_just_pressed(KeyCode::Escape);
            reorder.end_early();
        }
    }
}

fn drag(
    mut events: MessageReader<Event>,
    time: Res<Time<Real>>,
    mut roots: Query<(&Drawn, &Shown, &mut Reorder, Has<UiTargetCamera>)>,
    panel: Option<Res<Panel>>,
    laid_out: Query<(&ComputedNode, &UiGlobalTransform)>,
    mut scrolls: Query<&mut ScrollPosition>,
    mut transforms: Query<&mut UiTransform>,
    mut bookmarks: ResMut<Bookmarks>,
    mut focus: ResMut<InputFocus>,
    mut commands: Commands,
) {
    // In logical pixels.
    let area = |entity: Entity| {
        let (node, transform) = laid_out.get(entity).ok()?;
        let scale = node.inverse_scale_factor();
        let area = Rect::from_center_size(transform.translation * scale, node.size() * scale);
        (!node.is_empty()).then_some(area)
    };
    let closed = panel.is_some_and(|panel| !panel.open);
    for event in events.read() {
        let Ok((drawn, shown, mut reorder, on_panel)) = roots.get_mut(event.root) else {
            continue;
        };
        let scroll = reorder.scroll.and_then(|id| drawn.scrolled(id));
        let scrolled = || {
            scroll
                .and_then(|e| scrolls.get(e).ok())
                .map_or(0.0, |s| s.y)
        };
        match event.kind {
            EventKind::Drag { from, to } if reorder.ignored != Some(event.element) => {
                if let Some(drag) = &mut reorder.drag {
                    drag.pointer = to;
                    continue;
                }
                let spots = (shown.0.iter())
                    .map(|spot| Some(area(drawn.entity(spot.moves)?)?.center()))
                    .collect::<Option<Vec<_>>>();
                let at = shown.0.iter().position(|spot| spot.take == event.element);
                reorder.ignored = None;
                reorder.drag = at.zip(spots).map(|(at, spots)| Drag {
                    take: event.element,
                    from: at,
                    order: shown.order().cloned().collect(),
                    spots,
                    scrolled: scrolled(),
                    pressed: from,
                    pointer: to,
                });
            }
            EventKind::Drop => {
                reorder.ignored = None;
                // Closing the headset's panel lets go too, which moves nothing.
                if let Some(drag) = reorder.drag.take()
                    && drag.is_of(shown)
                    && !(on_panel && closed)
                {
                    let (_, to) = drag.landing(scrolled());
                    bookmarks.place(&drag.order[drag.from], to);
                    if reorder.scroll.is_some() {
                        // It would go to a neighbour of a row that changes column, and the list
                        // would scroll there.
                        focus.clear();
                    }
                }
            }
            _ => {}
        }
    }
    for (drawn, shown, mut reorder, _) in &mut roots {
        let held = reorder.drag.as_ref().is_some_and(|drag| {
            drag.is_of(shown) && drawn.entity(drag.take).and_then(area).is_some()
        });
        if !held {
            if reorder.drag.is_some() {
                reorder.end_early();
            }
            if !reorder.moved.is_empty() {
                for entity in std::mem::take(&mut reorder.moved) {
                    if let Ok(mut transform) = transforms.get_mut(entity) {
                        transform.translation = Val2::ZERO;
                        commands.entity(entity).remove::<GlobalZIndex>();
                    }
                }
            }
            continue;
        }
        let scroll = reorder.scroll.and_then(|id| drawn.scrolled(id));
        let Some(drag) = &reorder.drag else { continue };
        let mut scrolled = 0.0;
        if let Some(entity) = scroll
            && let Some(area) = area(entity)
            && let Ok(mut position) = scrolls.get_mut(entity)
        {
            let by = if drag.pointer.y < area.min.y + EDGE {
                -1.0
            } else if drag.pointer.y > area.max.y - EDGE {
                1.0
            } else {
                0.0
            };
            let most = laid_out.get(entity).map_or(0.0, |(node, _)| {
                (node.content_size().y - node.size().y) * node.inverse_scale_factor()
            });
            let to = position.y + by * SCROLL * time.delta_secs();
            let to = to.clamp(0.0, most.max(0.0));
            if by != 0.0 && to != position.y {
                position.y = to;
            }
            scrolled = position.y;
        }
        let (moved, to) = drag.landing(scrolled);
        let share = 1.0 - (-SLIDE * time.delta_secs()).exp();
        let mut entities = Vec::new();
        for (at, spot) in shown.0.iter().enumerate() {
            let Some(entity) = drawn.entity(spot.moves) else {
                continue;
            };
            let Ok(mut transform) = transforms.get_mut(entity) else {
                continue;
            };
            let offset = if at == drag.from {
                commands.entity(entity).insert(GlobalZIndex(LAYER));
                moved
            } else {
                let aside = drag.spots[drag.slides_to(at, to)] - drag.spots[at];
                let Val2 {
                    x: Val::Px(x),
                    y: Val::Px(y),
                } = transform.translation
                else {
                    continue;
                };
                Vec2::new(x, y).lerp(aside, share)
            };
            transform.translation = Val2::px(offset.x, offset.y);
            entities.push(entity);
        }
        reorder.moved = entities;
    }
}

#[cfg(test)]
mod tests {
    use bevy::input::keyboard::Key;
    use bevy::input_focus::FocusCause;
    use bevy::picking::pointer::{PointerAction, PointerButton};
    use ui::UiRoot;

    use super::*;
    use crate::bookmarks_screen::BookmarksScreen;
    use crate::choices::Choices;
    use crate::frame::FramePlugin;
    use crate::history::HistoryPlugin;
    use crate::nav::find;
    use crate::nav::tests::{click, point};
    use crate::places::Status;
    use crate::places::tests::{add_walking, app_with, example, press_and_release, travel};
    use crate::sheets::{OpenSheet, Sheet, SheetsPlugin};
    use crate::top_bar::{TopBar, TopBarPlugin};

    /// An app with bookmarks named by their numbers, up to `count`.
    fn with_bookmarks(count: usize) -> App {
        let mut app = app_with(|app| {
            add_walking(app);
            app.add_plugins((HistoryPlugin, TopBarPlugin, FramePlugin, SheetsPlugin));
        });
        travel(&mut app, &example("meadow"));
        for n in (0..count).rev() {
            let mut bookmarks = app.world_mut().resource_mut::<Bookmarks>();
            bookmarks.add(&address(n), &n.to_string());
        }
        app
    }

    fn address(n: usize) -> Address {
        Address::parse(&format!("place://a.com/{n}")).unwrap()
    }

    /// Opens what the address drops down.
    fn with_shelf(count: usize) -> App {
        let mut app = with_bookmarks(count);
        let address = entity::<TopBar>(&mut app, "address");
        let mut focus = app.world_mut().resource_mut::<InputFocus>();
        focus.set(address, FocusCause::Navigated);
        (0..3).for_each(|_| app.update());
        app
    }

    fn with_list(count: usize) -> App {
        let mut app = with_bookmarks(count);
        app.world_mut().resource_mut::<OpenSheet>().0 = Some(Sheet::Bookmarks);
        (0..4).for_each(|_| app.update());
        app
    }

    fn order(app: &App) -> String {
        let list = app.world().resource::<Bookmarks>().list();
        list.iter().map(|b| b.name.as_str()).collect()
    }

    fn entity<T: Component>(app: &mut App, id: &str) -> Entity {
        let mut roots = app
            .world_mut()
            .query_filtered::<(&UiRoot, &Drawn), With<T>>();
        let (ui, drawn) = roots.single(app.world()).unwrap();
        drawn.entity(find(&ui.tree, id)).unwrap()
    }

    fn card<T: Component>(app: &mut App, n: usize) -> Entity {
        let mut roots = app
            .world_mut()
            .query_filtered::<(&Drawn, &Shown), With<T>>();
        let (drawn, shown) = roots.single(app.world()).unwrap();
        let card = shown.0.iter().find(|s| s.address == address(n)).unwrap();
        drawn.entity(card.take).unwrap()
    }

    fn middle(app: &App, entity: Entity) -> Vec2 {
        let scale = app.world().get::<ComputedNode>(entity).unwrap();
        let transform = app.world().get::<UiGlobalTransform>(entity).unwrap();
        transform.translation * scale.inverse_scale_factor()
    }

    fn hidden(app: &App, entity: Entity) -> bool {
        app.world().get::<ComputedNode>(entity).unwrap().is_empty()
    }

    fn chooses<T: Component>(app: &mut App) -> bool {
        let mut roots = app.world_mut().query_filtered::<&Choices, With<T>>();
        roots.single(app.world()).unwrap().0.is_some()
    }

    fn move_to(app: &mut App, from: Vec2, to: Vec2) {
        point(app, to, PointerAction::Move { delta: to - from });
    }

    /// Presses at `from` and moves to `to`, still holding.
    fn hold(app: &mut App, from: Vec2, to: Vec2) {
        move_to(app, Vec2::ZERO, from);
        point(app, from, PointerAction::Press(PointerButton::Primary));
        move_to(app, from, to);
    }

    fn let_go(app: &mut App, at: Vec2) {
        point(app, at, PointerAction::Release(PointerButton::Primary));
    }

    #[test]
    fn a_card_dropped_on_the_shelfs_last_spot_stays_on_it() {
        let mut app = with_shelf(7);
        let (first, last) = (card::<TopBar>(&mut app, 0), card::<TopBar>(&mut app, 3));
        let (from, to) = (middle(&app, first), middle(&app, last));
        hold(&mut app, from, to);
        assert!(!hidden(&app, first), "the drop-down closed");
        assert!(middle(&app, first).distance(to) < 1.0, "it follows");
        assert_eq!(order(&app), "0123456");
        let_go(&mut app, to);
        assert_eq!(order(&app), "1230456");
        let now = card::<TopBar>(&mut app, 0);
        assert!(middle(&app, now).distance(to) < 1.0);
        assert!(app.world().resource::<Status>().loading.is_none());
    }

    #[test]
    fn a_press_that_wobbles_goes_there() {
        let mut app = with_shelf(3);
        let card = card::<TopBar>(&mut app, 1);
        let at = middle(&app, card);
        hold(&mut app, at, at + Vec2::splat(4.0));
        let_go(&mut app, at + Vec2::splat(4.0));
        let status = app.world().resource::<Status>();
        assert!(status.loading.is_some() || status.failed.is_some());
        assert_eq!(order(&app), "012");
    }

    #[test]
    fn a_row_lands_in_the_other_column() {
        let mut app = with_list(4);
        let [zero, three] = [0, 3].map(|n| card::<BookmarksScreen>(&mut app, n));
        let (from, to) = (middle(&app, zero), middle(&app, three));
        assert!(to.x > from.x + 100.0 && to.y > from.y + 10.0);
        hold(&mut app, from, to);
        let_go(&mut app, to);
        assert_eq!(order(&app), "1230");
        let now = card::<BookmarksScreen>(&mut app, 0);
        assert!(middle(&app, now).distance(to) < 1.0);
    }

    #[test]
    fn escape_puts_a_dragged_bookmark_back_and_leaves_the_sheet_open() {
        let mut app = with_list(4);
        let [zero, three] = [0, 3].map(|n| card::<BookmarksScreen>(&mut app, n));
        let (from, to) = (middle(&app, zero), middle(&app, three));
        hold(&mut app, from, to);
        press_and_release(&mut app, KeyCode::Escape, Key::Escape);
        app.update();
        assert!(middle(&app, zero).distance(from) < 1.0);
        move_to(&mut app, to, to + Vec2::Y);
        let_go(&mut app, to);
        assert_eq!(order(&app), "0123");
        assert!(app.world().resource::<OpenSheet>().is(Sheet::Bookmarks));
        hold(&mut app, from, to);
        let_go(&mut app, to);
        assert_eq!(order(&app), "1230", "it can be dragged again");
    }

    #[test]
    fn another_button_pressed_during_a_drag_leaves_it_going() {
        let mut app = with_list(4);
        let [zero, three] = [0, 3].map(|n| card::<BookmarksScreen>(&mut app, n));
        let (from, to) = (middle(&app, zero), middle(&app, three));
        hold(&mut app, from, to);
        point(&mut app, to, PointerAction::Press(PointerButton::Secondary));
        let_go(&mut app, to);
        assert_eq!(order(&app), "1230");
    }

    #[test]
    fn holding_a_row_at_the_lists_edge_scrolls_it() {
        let mut app = with_list(40);
        let row = card::<BookmarksScreen>(&mut app, 0);
        let list = entity::<BookmarksScreen>(&mut app, "all");
        let from = middle(&app, row);
        let node = app.world().get::<ComputedNode>(list).unwrap();
        let half = node.size().y * node.inverse_scale_factor() / 2.0;
        let edge = Vec2::new(from.x, middle(&app, list).y + half - 5.0);
        hold(&mut app, from, edge);
        let end = std::time::Instant::now() + std::time::Duration::from_millis(600);
        while std::time::Instant::now() < end {
            app.update();
        }
        let_go(&mut app, edge);
        let position = app.world().resource::<Bookmarks>().position(&address(0));
        // Nine rows of two fit without scrolling.
        assert!(position.unwrap() >= 18, "{position:?}");
    }

    #[test]
    fn a_menu_step_moves_it_by_one_and_keeps_the_drop_down_open() {
        let mut app = with_shelf(6);
        let step = |app: &mut App, n: usize, item: &str| {
            let card = card::<TopBar>(app, n);
            let at = middle(app, card);
            click(app, at, PointerButton::Secondary);
            let item = entity::<TopBar>(app, item);
            let at = middle(app, item);
            click(app, at, PointerButton::Primary);
        };
        step(&mut app, 1, "choose_forward");
        assert_eq!(order(&app), "102345");
        let moved = card::<TopBar>(&mut app, 1);
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(moved));
        assert!(!hidden(&app, moved) && !chooses::<TopBar>(&mut app));
        step(&mut app, 1, "choose_forward");
        assert_eq!(order(&app), "102345", "it's already first");
        press_and_release(&mut app, KeyCode::Escape, Key::Escape);

        let mut app = with_shelf(6);
        step(&mut app, 3, "choose_back");
        assert_eq!(order(&app), "012435");
        let address = entity::<TopBar>(&mut app, "address");
        let focus = app.world().resource::<InputFocus>().get();
        assert_eq!(focus, Some(address), "it left the shelf");
    }

    #[test]
    fn the_menu_key_opens_the_lists_menu_and_escape_closes_only_that() {
        let mut app = with_list(3);
        let row = card::<BookmarksScreen>(&mut app, 1);
        let mut focus = app.world_mut().resource_mut::<InputFocus>();
        focus.set(row, FocusCause::Navigated);
        press_and_release(&mut app, KeyCode::ContextMenu, Key::ContextMenu);
        (0..2).for_each(|_| app.update());
        assert!(chooses::<BookmarksScreen>(&mut app));
        press_and_release(&mut app, KeyCode::Escape, Key::Escape);
        app.update();
        assert!(!chooses::<BookmarksScreen>(&mut app));
        assert!(app.world().resource::<OpenSheet>().is(Sheet::Bookmarks));
    }
}
