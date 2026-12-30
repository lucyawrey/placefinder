//! Selecting text with the mouse inside an element that's `selectable`, and copying it.

use std::collections::HashMap;
use std::ops::Range;

use bevy::clipboard::Clipboard;
use bevy::ecs::system::SystemParam;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::input_focus::FocusedInput;
use bevy::picking::pointer::PointerButton;
use bevy::prelude::*;
use bevy::text::{
    ComputedTextBlock, EditableText, TextCursorStyle, TextLayoutInfo, TextReadWriteMode,
};
use bevy::ui_widgets::Button as Pressable;

use crate::element::Kind;
use crate::plugin::{Drawn, Draws, UiRoot};
use crate::tree::{Id, Tree};

/// The text that's selected, if any.
#[derive(Resource, Default)]
pub(crate) struct Selection(Option<Selected>);

struct Selected {
    /// The selectable element it's in.
    area: Entity,
    /// Where the press was and where it was dragged to: a text, and a byte in its words.
    from: (Entity, usize),
    to: (Entity, usize),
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

    /// The text nearest to a pointer, and the place in its words.
    fn at(&self, area: Entity, pointer: Vec2) -> Option<(Entity, usize)> {
        let near = |text: Entity| {
            let (block, node, transform, target) = self.laid_out.get(text).ok()?;
            let point = pointer * target.scale_factor() / self.scale.0;
            let point = transform.try_inverse()?.transform_point2(point);
            let content = node.content_box();
            let away = (point - point.clamp(content.min, content.max)).abs();
            Some((away, text, byte_at(block, point - content.min)))
        };
        (self.within(area).into_iter().filter_map(near))
            .min_by(|(a, ..), (b, ..)| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)))
            .map(|(_, text, byte)| (text, byte))
    }

    /// Which part of each text is selected, in reading order.
    fn selected(&self, selection: &Selection) -> Vec<(Entity, Range<usize>)> {
        let Some(Selected { area, from, to }) = &selection.0 else {
            return Vec::new();
        };
        let texts = self.within(*area);
        let place = |(text, byte): (Entity, usize)| {
            Some((texts.iter().position(|&other| other == text)?, byte))
        };
        let (Some(from), Some(to)) = (place(*from), place(*to)) else {
            return Vec::new();
        };
        let (first, last) = (from.min(to), from.max(to));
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

/// The bytes each character takes, where it is, and whether it ends the line, line by line.
fn characters(block: &ComputedTextBlock) -> Vec<Vec<(Range<usize>, Rect, bool)>> {
    (block.buffer().lines())
        .map(|line| {
            let metrics = line.metrics();
            let mut x = metrics.offset;
            let mut characters = Vec::new();
            for run in line.runs() {
                for cluster in run.visual_clusters() {
                    let start = x;
                    x += cluster.advance();
                    let place =
                        Rect::new(start, metrics.block_min_coord, x, metrics.block_max_coord);
                    characters.push((cluster.text_range(), place, cluster.is_hard_line_break()));
                }
            }
            characters
        })
        .collect()
}

/// The byte nearest to a point in a text.
fn byte_at(block: &ComputedTextBlock, point: Vec2) -> usize {
    let lines = characters(block);
    let line = (lines.iter())
        .take_while(|line| {
            line.first()
                .is_some_and(|(_, place, _)| place.min.y <= point.y)
        })
        .last()
        .or(lines.first());
    let mut byte = 0;
    for (at, (bytes, place, ends)) in line.into_iter().flatten().enumerate() {
        if at == 0 {
            byte = bytes.start;
        }
        if *ends || point.x < place.center().x {
            break;
        }
        byte = bytes.end;
    }
    byte
}

/// Where a part of a text is, with one box for each line.
fn boxes(block: &ComputedTextBlock, part: &Range<usize>) -> Vec<Rect> {
    (characters(block).into_iter())
        .filter_map(|line| {
            (line.into_iter())
                .filter(|(bytes, ..)| bytes.start >= part.start && bytes.end <= part.end)
                .map(|(_, place, _)| place)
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
    selection.0 = area.and_then(|area| {
        let from = texts.at(area, press.pointer.position)?;
        Some(Selected {
            area,
            from,
            to: from,
        })
    });
}

pub(crate) fn drag(drag: On<PointerDrag>, texts: Texts, mut selection: ResMut<Selection>) {
    if drag.button == PointerButton::Primary
        && let Some(selected) = &mut selection.0
        && selected.area == drag.entity
        && let Some(to) = texts.at(selected.area, drag.pointer.position)
    {
        selected.to = to;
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
    use bevy::camera::NormalizedRenderTarget;
    use bevy::ecs::system::RunSystemOnce;
    use bevy::picking::backend::HitData;
    use bevy::picking::events::Pointer;
    use bevy::picking::pointer::{Location, PointerId};
    use bevy::render::RenderPlugin;
    use bevy::render::settings::WgpuSettings;
    use bevy::window::{PrimaryWindow, WindowRef};
    use bevy::winit::WinitPlugin;

    use super::*;
    use crate::element::{Direction, Element};
    use crate::theme::Theme;

    fn text(words: &str) -> Element {
        Element {
            text: words.into(),
            ..Element::new(Kind::Text)
        }
    }

    /// Two lines, a list item beside its bullet, a button, and a last line, with the entities that
    /// draw the first and the last.
    fn page() -> (App, Entity, Entity) {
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
        ));
        app.finish();
        app.cleanup();
        app.world_mut().spawn(Camera2d);
        let mut tree = Tree::new(Element {
            selectable: true,
            ..Element::new(Kind::Box)
        });
        let top = tree.root();
        let first = tree.append(top, text("one "));
        tree.append(
            first,
            Element {
                text: "twö\nthree".into(),
                bold: Some(true),
                ..Element::new(Kind::Span)
            },
        );
        let row = tree.append(
            top,
            Element {
                direction: Some(Direction::Horizontal),
                ..Element::new(Kind::Box)
            },
        );
        tree.append(row, text("•"));
        tree.append(row, text("item"));
        let button = tree.append(
            top,
            Element {
                pressable: true,
                ..Element::new(Kind::Box)
            },
        );
        tree.append(button, text("button"));
        let last = tree.append(top, text("last"));
        let root = app.world_mut().spawn((
            Node {
                width: percent(100),
                ..default()
            },
            UiRoot {
                tree,
                theme: Theme::default(),
                assets: String::new(),
                tab_group: 0,
                see_through: false,
            },
        ));
        let root = root.id();
        (0..4).for_each(|_| app.update());
        let drawn = app.world().get::<Drawn>(root).unwrap();
        let (first, last) = (drawn.entity(first).unwrap(), drawn.entity(last).unwrap());
        (app, first, last)
    }

    /// A point just inside a text's first or last line, at its left or far past its right end.
    fn point(app: &App, text: Entity, right: bool, bottom: bool) -> Vec2 {
        let node = app.world().get::<ComputedNode>(text).unwrap();
        let center = app.world().get::<UiGlobalTransform>(text).unwrap();
        let half = node.size() / 2.0;
        center.translation
            + vec2(
                if right { half.x + 500.0 } else { -half.x },
                if bottom { half.y - 2.0 } else { 2.0 - half.y },
            )
    }

    /// Drags from a point in `text` to another, and says what copying takes.
    fn select(app: &mut App, text: Entity, from: Vec2, to: Vec2) -> String {
        let mut windows = app
            .world_mut()
            .query_filtered::<Entity, With<PrimaryWindow>>();
        let window = windows.single(app.world()).unwrap();
        let target = WindowRef::Primary.normalize(Some(window)).unwrap();
        let pointer = |position| {
            let target = NormalizedRenderTarget::Window(target);
            Pointer::new(PointerId::Mouse, Location { target, position })
        };
        app.world_mut().trigger(PointerPress {
            entity: text,
            pointer: pointer(from),
            button: PointerButton::Primary,
            hit: HitData::new(window, 0.0, None, None),
            count: 1,
        });
        app.world_mut().trigger(PointerDrag {
            entity: text,
            pointer: pointer(to),
            button: PointerButton::Primary,
            distance: to - from,
            delta: to - from,
        });
        app.update();
        let copied = |texts: Texts, selection: Res<Selection>| texts.copied(&selection);
        app.world_mut().run_system_once(copied).unwrap()
    }

    fn marked(app: &App, text: Entity) -> usize {
        let layout = app.world().get::<TextLayoutInfo>(text).unwrap();
        layout.selection_rects.len()
    }

    #[test]
    fn dragging_selects_text_across_elements_but_not_in_buttons() {
        let (mut app, first, last) = page();
        let (start, end) = (
            point(&app, first, false, false),
            point(&app, last, true, true),
        );
        let all = "one twö\nthree\n• item\nlast";
        assert_eq!(select(&mut app, first, start, end), all);
        assert_eq!((marked(&app, first), marked(&app, last)), (2, 1));
        assert_eq!(select(&mut app, last, end, start), all, "backwards");
    }

    #[test]
    fn a_line_is_selected_without_its_line_break_and_a_click_selects_nothing() {
        let (mut app, first, _) = page();
        let start = point(&app, first, false, false);
        let line_end = point(&app, first, true, false);
        assert_eq!(select(&mut app, first, start, line_end), "one twö");
        assert_eq!(marked(&app, first), 1);
        assert_eq!(select(&mut app, first, start, start), "");
        assert_eq!(marked(&app, first), 0);
    }
}
