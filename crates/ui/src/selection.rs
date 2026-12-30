//! Selecting text with the mouse inside an element that's `selectable`, and copying it.

use std::collections::HashMap;
use std::ops::Range;

use bevy::clipboard::Clipboard;
use bevy::ecs::system::SystemParam;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::input_focus::FocusedInput;
use bevy::picking::pointer::{PointerButton, PointerId, PointerLocation, PointerPressState};
use bevy::prelude::*;
use bevy::text::{
    ComputedTextBlock, EditableText, TextCursorStyle, TextLayoutInfo, TextReadWriteMode,
};
use bevy::ui_widgets::{Button as Pressable, ScrollArea};

use crate::element::Kind;
use crate::plugin::{Drawn, Draws, UiRoot};
use crate::tree::{Id, Tree};

/// The text that's selected, if any.
#[derive(Resource, Default)]
pub(crate) struct Selection(Option<Selected>);

struct Selected {
    /// The selectable element it's in.
    area: Entity,
    /// What was pressed, and what it was dragged to.
    from: Piece,
    to: Piece,
    /// Whether it grows by whole words, after a double-click.
    words: bool,
    /// The pointer that's still dragging it.
    pointer: Option<PointerId>,
}

/// A text and the bytes of a word in it, or of no more than a place between two characters.
type Piece = (Entity, Range<usize>);

/// How far a drag past the edge scrolls each second, for each pixel it's past it.
const SCROLL: f32 = 8.0;

struct Character {
    bytes: Range<usize>,
    place: Rect,
    starts_word: bool,
    ends_line: bool,
}

#[derive(SystemParam)]
pub(crate) struct Texts<'w, 's> {
    roots: Query<'w, 's, (&'static UiRoot, &'static Drawn)>,
    drawn: Query<'w, 's, &'static Draws>,
    laid_out: Query<
        'w,
        's,
        (
            &'static ComputedTextBlock,
            &'static ComputedNode,
            &'static UiGlobalTransform,
            &'static ComputedUiRenderTargetInfo,
        ),
    >,
    words: Query<'w, 's, (Option<&'static Text>, Option<&'static TextSpan>)>,
    scale: Res<'w, UiScale>,
}

impl Texts<'_, '_> {
    fn selectable(&self, entity: Entity) -> bool {
        (self.drawn.get(entity).ok())
            .and_then(|draws| Some((draws.id, self.roots.get(draws.root).ok()?.0)))
            .is_some_and(|(id, ui)| ui.tree.contains(id) && ui.tree.element(id).selectable)
    }

    /// The texts in an area that can be selected, in reading order.
    fn within(&self, area: Entity) -> Vec<Entity> {
        let Ok(&Draws { root, id }) = self.drawn.get(area) else {
            return Vec::new();
        };
        let Ok((ui, drawn)) = self.roots.get(root) else {
            return Vec::new();
        };
        let mut ids = Vec::new();
        if ui.tree.contains(id) {
            collect(&ui.tree, id, &mut ids);
        }
        (ids.into_iter())
            .filter_map(|id| drawn.entity(id))
            .filter(|&text| (self.laid_out.get(text)).is_ok_and(|(_, node, ..)| !node.is_empty()))
            .collect()
    }

    /// The word nearest to a pointer, or only the nearest place between two characters.
    fn at(&self, area: Entity, pointer: Vec2, word: bool) -> Option<Piece> {
        let near = |text: Entity| {
            let (_, node, transform, target) = self.laid_out.get(text).ok()?;
            let point = pointer * target.scale_factor() / self.scale.0;
            let point = transform.try_inverse()?.transform_point2(point);
            let content = node.content_box();
            let away = (point - point.clamp(content.min, content.max)).abs();
            Some((away, text, point - content.min))
        };
        let (_, text, point) = (self.within(area).into_iter().filter_map(near))
            .min_by(|(a, ..), (b, ..)| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)))?;
        let (block, ..) = self.laid_out.get(text).ok()?;
        Some((text, bytes_at(block, point, word)))
    }

    /// Which part of each text is selected, in reading order.
    fn selected(&self, selection: &Selection) -> Vec<(Entity, Range<usize>)> {
        let Some(Selected { area, from, to, .. }) = &selection.0 else {
            return Vec::new();
        };
        let texts = self.within(*area);
        let place = |(text, bytes): &Piece| {
            let at = texts.iter().position(|other| other == text)?;
            Some(((at, bytes.start), (at, bytes.end)))
        };
        let (Some(from), Some(to)) = (place(from), place(to)) else {
            return Vec::new();
        };
        let (first, last) = (from.0.min(to.0), from.1.max(to.1));
        (first.0..=last.0)
            .map(|at| {
                let start = if at == first.0 { first.1 } else { 0 };
                let end = if at == last.0 { last.1 } else { usize::MAX };
                (texts[at], start..end)
            })
            .filter(|(_, part)| !part.is_empty())
            .collect()
    }

    /// The selected words, with texts beside each other on one line.
    fn copied(&self, selection: &Selection) -> String {
        let mut copied = String::new();
        let mut bottom = f32::MIN;
        for (text, part) in self.selected(selection) {
            let Ok((block, node, transform, _)) = self.laid_out.get(text) else {
                continue;
            };
            let words: String = (block.entities().iter())
                .filter_map(|part| self.words.get(part.entity).ok())
                .filter_map(|(text, span)| text.map(|t| &t.0).or(span.map(|s| &s.0)))
                .map(String::as_str)
                .collect();
            let half = node.size().y / 2.0;
            if !copied.is_empty() {
                let beside = transform.translation.y - half < bottom;
                copied.push(if beside { ' ' } else { '\n' });
            }
            bottom = transform.translation.y + half;
            let end = part.end.min(words.len());
            copied.push_str(words.get(part.start..end).unwrap_or_default());
        }
        copied
    }
}

fn collect(tree: &Tree, id: Id, texts: &mut Vec<Id>) {
    let element = tree.element(id);
    if element.hidden || element.pressable() {
        return;
    }
    if element.kind == Kind::Text {
        texts.push(id);
        return;
    }
    for &child in tree.children(id) {
        collect(tree, child, texts);
    }
}

/// A text's characters, line by line.
fn characters(block: &ComputedTextBlock) -> Vec<Vec<Character>> {
    (block.buffer().lines())
        .map(|line| {
            let metrics = line.metrics();
            let mut x = metrics.offset;
            let mut characters = Vec::new();
            for run in line.runs() {
                for cluster in run.visual_clusters() {
                    let left = x;
                    x += cluster.advance();
                    characters.push(Character {
                        bytes: cluster.text_range(),
                        place: Rect::new(left, metrics.block_min_coord, x, metrics.block_max_coord),
                        starts_word: cluster.is_word_boundary(),
                        ends_line: cluster.is_hard_line_break(),
                    });
                }
            }
            characters
        })
        .collect()
}

/// The bytes of the word nearest to a point in a text, or the place between two characters.
fn bytes_at(block: &ComputedTextBlock, point: Vec2, word: bool) -> Range<usize> {
    let lines = characters(block);
    let line = (lines.iter())
        .take_while(|line| (line.first()).is_some_and(|c| c.place.min.y <= point.y))
        .last()
        .or(lines.first());
    let Some(first) = line.and_then(|line| line.first()) else {
        return 0..0;
    };
    let on = || line.into_iter().flatten().take_while(|c| !c.ends_line);
    if !word {
        let byte = (on().take_while(|c| c.place.center().x <= point.x).last())
            .map_or(first.bytes.start, |c| c.bytes.end);
        return byte..byte;
    }
    let byte = (on().find(|c| point.x < c.place.max.x))
        .or(on().last())
        .map_or(first.bytes.start, |c| c.bytes.start);
    let all = || lines.iter().flatten();
    let edges = || {
        all()
            .filter(|c| c.starts_word || c.ends_line)
            .map(|c| c.bytes.start)
    };
    let start = edges().filter(|&edge| edge <= byte).max().unwrap_or(0);
    let end = (edges().filter(|&edge| edge > byte).min())
        .or(all().map(|c| c.bytes.end).max())
        .unwrap_or(start);
    start..end
}

/// Where a part of a text is, with one box for each line.
fn boxes(block: &ComputedTextBlock, part: &Range<usize>) -> Vec<Rect> {
    (characters(block).into_iter())
        .filter_map(|line| {
            (line.into_iter())
                .filter(|c| c.bytes.start >= part.start && c.bytes.end <= part.end)
                .map(|c| c.place)
                .reduce(|a, b| a.union(b))
        })
        .collect()
}

/// Any press ends the selection, and one in a selectable element starts another.
pub(crate) fn press(
    press: On<PointerPress>,
    texts: Texts,
    parents: Query<&ChildOf>,
    pressable: Query<(), With<Pressable>>,
    mut selection: ResMut<Selection>,
) {
    if press.button != PointerButton::Primary || press.entity != press.original_event_target() {
        return;
    }
    let area = std::iter::once(press.entity)
        .chain(parents.iter_ancestors(press.entity))
        .take_while(|&entity| !pressable.contains(entity))
        .find(|&entity| texts.selectable(entity));
    let words = press.count > 1;
    selection.0 = area.and_then(|area| {
        let from = texts.at(area, press.pointer.position, words)?;
        Some(Selected {
            area,
            to: from.clone(),
            from,
            words,
            pointer: Some(press.pointer.id),
        })
    });
}

/// Selects up to where the pointer is, and scrolls while it's past the edge of what scrolls. It asks
/// for the pointer each frame, since a drag's events end when what was pressed is redrawn.
pub(crate) fn drag(
    texts: Texts,
    pointers: Query<(&PointerId, &PointerLocation, &PointerPressState)>,
    parents: Query<&ChildOf>,
    mut scrolled: Query<
        (
            &mut ScrollPosition,
            &ComputedNode,
            &UiGlobalTransform,
            &ComputedUiRenderTargetInfo,
        ),
        With<ScrollArea>,
    >,
    time: Res<Time>,
    mut selection: ResMut<Selection>,
) {
    let Some((selected, id)) = (selection.0.as_mut()).and_then(|s| s.pointer.map(|id| (s, id)))
    else {
        return;
    };
    let pointer = pointers.iter().find(|(other, ..)| **other == id);
    let Some((location, state)) = pointer.and_then(|(_, at, state)| Some((at.location()?, state)))
    else {
        selected.pointer = None;
        return;
    };
    let mut at = location.position;
    let area = (parents.iter_ancestors(selected.area)).find(|&e| scrolled.contains(e));
    if let Some((mut scroll, node, transform, target)) = area.and_then(|e| scrolled.get_mut(e).ok())
    {
        let scale = target.scale_factor() / texts.scale.0;
        let shown = Rect::from_center_size(transform.translation / scale, node.size() / scale);
        // Not what's scrolled out of view.
        at = at.clamp(shown.min, shown.max);
        let past = location.position.y - at.y;
        if past != 0.0 {
            let furthest = (node.content_size().y - node.size().y) * node.inverse_scale_factor();
            let to = scroll.y + past * SCROLL * time.delta_secs();
            scroll.y = to.clamp(0.0, furthest.max(0.0));
        }
    }
    if let Some(to) = texts.at(selected.area, at, selected.words) {
        selected.to = to;
    }
    if !state.is_primary_pressed() {
        selected.pointer = None;
    }
}

/// Copies the selected text with Ctrl+C, or Cmd+C on macOS. A text input copies its own.
pub(crate) fn copy(
    input: On<FocusedInput<KeyboardInput>>,
    keys: Res<ButtonInput<KeyCode>>,
    inputs: Query<(), With<EditableText>>,
    texts: Texts,
    selection: Res<Selection>,
    clipboard: Option<ResMut<Clipboard>>,
) {
    let held = match cfg!(target_os = "macos") {
        true => [KeyCode::SuperLeft, KeyCode::SuperRight],
        false => [KeyCode::ControlLeft, KeyCode::ControlRight],
    };
    let key = &input.input;
    let asks = matches!(&key.logical_key, Key::Character(c) if c.eq_ignore_ascii_case("c"))
        && key.state.is_pressed()
        && !key.repeat
        && keys.any_pressed(held);
    if !asks
        || input.focused_entity != input.original_event_target()
        || inputs.contains(input.focused_entity)
    {
        return;
    }
    let copied = texts.copied(&selection);
    if !copied.is_empty()
        && let Some(mut clipboard) = clipboard
        && let Err(e) = clipboard.set_text(copied)
    {
        error!("can't copy: {e}");
    }
}

/// Marks the selected text, again after each layout, which forgets it.
pub(crate) fn highlight(
    selection: Res<Selection>,
    texts: Texts,
    mut drawn: Query<
        (Entity, &Draws, &ComputedTextBlock, &mut TextLayoutInfo),
        Without<EditableText>,
    >,
    mut commands: Commands,
) {
    if selection.0.is_none() && !selection.is_changed() {
        return;
    }
    let selected: HashMap<_, _> = texts.selected(&selection).into_iter().collect();
    for (entity, draws, block, mut layout) in &mut drawn {
        let boxes = (selected.get(&entity)).map_or(Vec::new(), |part| boxes(block, part));
        if layout.selection_rects == boxes {
            continue;
        }
        layout.selection_rects = boxes;
        if let Ok((ui, _)) = texts.roots.get(draws.root) {
            let [red, green, blue] = ui.theme.selection;
            // Bevy draws a selection only in text with both of these.
            commands.entity(entity).insert((
                TextReadWriteMode::ReadOnly,
                TextCursorStyle {
                    unfocused_selection_color: Color::srgb_u8(red, green, blue),
                    ..default()
                },
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bevy::camera::NormalizedRenderTarget;
    use bevy::ecs::system::RunSystemOnce;
    use bevy::picking::pointer::{Location, PointerAction, PointerInput};
    use bevy::render::RenderPlugin;
    use bevy::render::settings::WgpuSettings;
    use bevy::time::TimeUpdateStrategy;
    use bevy::window::{PrimaryWindow, WindowRef};
    use bevy::winit::WinitPlugin;

    use super::*;
    use crate::read::read;
    use crate::theme::Theme;

    const PRESS: PointerAction = PointerAction::Press(PointerButton::Primary);
    const RELEASE: PointerAction = PointerAction::Release(PointerButton::Primary);

    /// Shows a page, with the entities that draw its texts `first` and `last`.
    fn page(source: &str) -> (App, Entity, Entity) {
        let mut app = App::new();
        app.add_plugins((
            DefaultPlugins
                .set(RenderPlugin {
                    render_creation: WgpuSettings {
                        backends: None,
                        ..default()
                    }
                    .into(),
                    ..default()
                })
                .disable::<WinitPlugin>()
                // On Windows, a second app built on the same thread crashes with these on.
                .disable::<bevy::audio::AudioPlugin>()
                .disable::<bevy::gilrs::GilrsPlugin>()
                .disable::<bevy::log::LogPlugin>(),
            crate::UiPlugin,
        ))
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            20,
        )));
        app.finish();
        app.cleanup();
        app.world_mut().spawn(Camera2d);
        let tree = read("page.cml", source).unwrap();
        let [first, last] = ["first", "last"].map(|id| tree.find(id).unwrap());
        let node = Node {
            width: percent(100),
            ..default()
        };
        let ui = UiRoot {
            tree,
            theme: Theme::default(),
            assets: String::new(),
            tab_group: 0,
            see_through: false,
        };
        let root = app.world_mut().spawn((node, ui)).id();
        (0..4).for_each(|_| app.update());
        let drawn = app.world().get::<Drawn>(root).unwrap();
        let (first, last) = (drawn.entity(first).unwrap(), drawn.entity(last).unwrap());
        (app, first, last)
    }

    fn lines() -> (App, Entity, Entity) {
        page(
            "<Box selectable=true>
  <Text id=\"first\"><Span text=\"one \"/><Span bold=true>twö</Span><Break/><Span>three</Span></Text>
  <Box direction=Horizontal><Text>•</Text><Text>item</Text></Box>
  <Box pressable=true><Text>button</Text></Box>
  <Text id=\"last\">last</Text>
</Box>",
        )
    }

    /// A point just inside a text's first or last line, from its left side or its right.
    fn point(app: &App, text: Entity, x: f32, bottom: bool) -> Vec2 {
        let node = app.world().get::<ComputedNode>(text).unwrap();
        let center = app.world().get::<UiGlobalTransform>(text).unwrap();
        let half = node.size() / 2.0;
        center.translation
            + vec2(
                if x < 0.0 { half.x + x } else { x - half.x },
                if bottom { half.y - 2.0 } else { 2.0 - half.y },
            )
    }

    fn point_at(app: &mut App, position: Vec2, actions: &[PointerAction]) {
        let mut windows = app
            .world_mut()
            .query_filtered::<Entity, With<PrimaryWindow>>();
        let window = windows.single(app.world()).unwrap();
        let target = WindowRef::Primary.normalize(Some(window)).unwrap();
        let target = NormalizedRenderTarget::Window(target);
        let location = Location { target, position };
        for action in [&[PointerAction::Move { delta: Vec2::ONE }], actions].concat() {
            let input = PointerInput::new(PointerId::Mouse, location.clone(), action);
            app.world_mut().write_message(input);
            app.update();
        }
    }

    fn copied(app: &mut App) -> String {
        let copied = |texts: Texts, selection: Res<Selection>| texts.copied(&selection);
        app.world_mut().run_system_once(copied).unwrap()
    }

    fn select(app: &mut App, from: Vec2, to: Vec2) -> String {
        point_at(app, from, &[PRESS]);
        point_at(app, to, &[RELEASE]);
        copied(app)
    }

    fn marked(app: &App, text: Entity) -> usize {
        let layout = app.world().get::<TextLayoutInfo>(text).unwrap();
        layout.selection_rects.len()
    }

    #[test]
    fn dragging_selects_text_across_elements_but_not_in_buttons() {
        let (mut app, first, last) = lines();
        let (start, end) = (
            point(&app, first, 1.0, false),
            point(&app, last, -1.0, true),
        );
        let all = "one twö\nthree\n• item\nlast";
        assert_eq!(select(&mut app, start, end), all);
        assert_eq!((marked(&app, first), marked(&app, last)), (2, 1));
        assert_eq!(select(&mut app, end, start), all, "backwards");
    }

    #[test]
    fn a_line_is_selected_without_its_line_break_and_a_click_selects_nothing() {
        let (mut app, first, _) = lines();
        let (start, end) = (
            point(&app, first, 1.0, false),
            point(&app, first, -1.0, false),
        );
        assert_eq!(select(&mut app, start, end), "one twö");
        assert_eq!(marked(&app, first), 1);
        assert_eq!(select(&mut app, end, end), "");
        assert_eq!(marked(&app, first), 0);
    }

    #[test]
    fn a_double_click_selects_a_word_and_dragging_on_adds_whole_words() {
        let (mut app, first, last) = lines();
        let word = point(&app, first, 12.0, false);
        point_at(&mut app, word, &[PRESS, RELEASE, PRESS]);
        assert_eq!(copied(&mut app), "one");
        let below = point(&app, last, 2.0, true);
        point_at(&mut app, below, &[RELEASE]);
        assert_eq!(copied(&mut app), "one twö\nthree\n• item\nlast");
        let past_the_end = point(&app, first, -1.0, false);
        point_at(&mut app, past_the_end, &[PRESS, RELEASE, PRESS]);
        assert_eq!(copied(&mut app), "twö");
    }

    #[test]
    fn holding_a_drag_past_the_edge_scrolls_until_its_let_go() {
        let rows: String = (0..40).map(|n| format!("<Text>row {n}</Text>")).collect();
        let (mut app, first, last) = page(&format!(
            "<Box height=Px(100.0) scroll=Vertical><Box selectable=true><Text id=\"first\">top</Text>{rows}<Text id=\"last\">end</Text></Box></Box>"
        ));
        let start = point(&app, first, 1.0, false);
        point_at(&mut app, start, &[PRESS]);
        point_at(&mut app, vec2(200.0, 200.0), &[]);
        let some = copied(&mut app);
        (0..10).for_each(|_| app.update());
        let more = copied(&mut app);
        assert!(more.len() > some.len() && !more.ends_with("end"), "{more}");
        point_at(&mut app, vec2(200.0, 200.0), &[RELEASE]);
        let let_go = copied(&mut app);
        (0..10).for_each(|_| app.update());
        assert_eq!(copied(&mut app), let_go);
        assert_eq!(marked(&app, last), 0);
    }
}
