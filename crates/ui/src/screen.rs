use accesskit::Role;
use bevy::ecs::query::QueryData;
use bevy::ecs::system::SystemParam;
use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::text::{ComputedTextBlock, EditableText, TextLayoutInfo};
use bevy::ui::{
    CalculatedClip, ComputedUiRenderTargetInfo, ComputedUiTargetCamera, UiGlobalTransform, UiStack,
};

use crate::element::{Element, Kind, Value};
use crate::plugin::{Drawn, Draws, UiRoot, chosen_text, label, role, slider_value};
use crate::tree::{Id, Tree};

/// Reads what the UI shows, for tools that use it from outside. Points and lengths are in the
/// physical pixels of what it's drawn on.
#[derive(SystemParam)]
pub struct Screen<'w, 's> {
    roots: Query<
        'w,
        's,
        (
            Entity,
            &'static UiRoot,
            &'static Drawn,
            &'static ComputedUiTargetCamera,
        ),
    >,
    layouts: Query<'w, 's, &'static bevy::ui::Node, With<UiRoot>>,
    stack: Res<'w, UiStack>,
    nodes: Query<'w, 's, Node>,
    draws: Query<'w, 's, &'static Draws>,
    parents: Query<'w, 's, &'static ChildOf>,
    typed: Query<'w, 's, &'static EditableText>,
    focus: Res<'w, InputFocus>,
}

#[derive(QueryData)]
struct Node {
    node: &'static ComputedNode,
    transform: &'static UiGlobalTransform,
    pickable: Option<&'static Pickable>,
    visibility: &'static InheritedVisibility,
    camera: &'static ComputedUiTargetCamera,
    target: &'static ComputedUiRenderTargetInfo,
    text: Option<(&'static TextLayoutInfo, &'static ComputedTextBlock)>,
    clip: Option<&'static CalculatedClip>,
}

/// An element as it's shown now.
#[derive(Clone, Debug)]
pub struct Shown {
    /// The one with the `UiRoot` it's in.
    pub root: Entity,
    /// Empty if the element has none.
    pub id: String,
    pub role: Role,
    pub words: String,
    /// What a control is set to: what's typed in a text input, or a select's chosen text.
    pub value: Option<Value>,
    pub disabled: bool,
    pub focused: bool,
    /// One, or for a link inside a sentence one for each piece of its text.
    pub areas: Vec<Rect>,
    /// The middle of an area, if a press there reaches the element now.
    pub press_at: Option<Vec2>,
}

impl Screen<'_, '_> {
    /// Every element of every root that's laid out, in the order of their files, shown or not. The
    /// parts of a sentence come as its words, apart from its links.
    pub fn elements(&self) -> Vec<Shown> {
        let laid_out = |root| {
            let layout = self.layouts.get(root);
            layout.is_ok_and(|layout| layout.display != Display::None)
        };
        let mut roots: Vec<_> = self.roots.iter().filter(|r| laid_out(r.0)).collect();
        roots.sort_by_key(|(_, ui, ..)| ui.tab_group);
        let mut shown = Vec::new();
        for (root, ui, ..) in roots {
            let mut left = vec![ui.tree.root()];
            while let Some(id) = left.pop() {
                shown.extend(self.describe(root, id));
                left.extend(ui.tree.children(id).iter().rev());
            }
        }
        shown
    }

    /// What a press at `point` reaches: a control, else the element on top.
    pub fn at(&self, point: Vec2) -> Option<Shown> {
        let camera = self.roots.iter().find_map(|(.., camera)| camera.get())?;
        let hit = self.topmost(camera, point)?;
        let (root, id) = self
            .control(hit)
            .or_else(|| self.holders(hit).next().map(|d| (d.root, d.id)))?;
        self.describe(root, id)
    }

    fn describe(&self, root: Entity, id: Id) -> Option<Shown> {
        let (_, ui, drawn, camera) = self.roots.get(root).ok()?;
        let element = ui.tree.element(id);
        let role = match element.kind {
            Kind::TextInput => Role::TextInput,
            _ => role(&ui.tree, id)?,
        };
        let entity = drawn.entity(id)?;
        let areas = self.areas(entity);
        let press_at = areas.iter().map(Rect::center).find(|&middle| {
            !element.disabled
                && camera
                    .get()
                    .and_then(|camera| self.topmost(camera, middle))
                    .and_then(|hit| self.control(hit))
                    == Some((root, id))
        });
        Some(Shown {
            root,
            id: element.id.clone(),
            role,
            words: label(&ui.tree, id),
            value: self.value(&ui.tree, id, entity),
            disabled: element.disabled,
            focused: self.focus.get() == Some(entity),
            areas,
            press_at,
        })
    }

    fn value(&self, tree: &Tree, id: Id, entity: Entity) -> Option<Value> {
        let element = tree.element(id);
        match element.kind {
            Kind::TextInput => {
                let typed = self.typed.get(entity).ok()?;
                Some(Value::Text(typed.value().to_string()))
            }
            Kind::Toggle => Some(Value::Bool(element.checked)),
            Kind::Slider => Some(Value::Number(slider_value(element))),
            Kind::Select => Some(Value::Text(chosen_text(tree, id).into())),
            _ => None,
        }
    }

    fn areas(&self, entity: Entity) -> Vec<Rect> {
        if let Ok(node) = self.nodes.get(entity) {
            return vec![Rect::from_center_size(
                node.transform.translation,
                node.node.size(),
            )];
        }
        // A link inside a sentence is drawn by the text that holds it.
        let Some(holder) = self
            .parents
            .get(entity)
            .ok()
            .and_then(|p| self.nodes.get(p.parent()).ok())
        else {
            return Vec::new();
        };
        let Some((layout, block)) = holder.text else {
            return Vec::new();
        };
        let corner = holder.transform.translation + holder.node.content_box().min;
        layout
            .run_geometry
            .iter()
            .filter(|run| {
                let section = block.entities().get(run.section_index as usize);
                section.is_some_and(|section| section.entity == entity)
            })
            .map(|run| Rect::from_corners(corner + run.bounds.min, corner + run.bounds.max))
            .collect()
    }

    /// The control that takes a press on `hit`, disabled or not.
    fn control(&self, hit: Entity) -> Option<(Entity, Id)> {
        self.holders(hit)
            .find(|draws| {
                let ui = self.roots.get(draws.root).map(|(_, ui, ..)| ui);
                ui.is_ok_and(|ui| takes_press(ui.tree.element(draws.id)))
            })
            .map(|draws| (draws.root, draws.id))
    }

    /// The elements `entity` is drawn for, innermost first.
    fn holders(&self, entity: Entity) -> impl Iterator<Item = &Draws> {
        std::iter::once(entity)
            .chain(self.parents.iter_ancestors(entity))
            .filter_map(|e| self.draws.get(e).ok())
    }

    /// What Bevy's UI picking finds first at `point`. That only answers for a pointer that's
    /// already there.
    fn topmost(&self, camera: Entity, point: Vec2) -> Option<Entity> {
        for &entity in self.stack.uinodes.iter().rev() {
            let Ok(node) = self.nodes.get(entity) else {
                continue;
            };
            let screen = Rect::from_corners(Vec2::ZERO, node.target.physical_size().as_vec2());
            let passes_through = node.pickable.is_some_and(|p| !p.should_block_lower);
            if passes_through
                || node.camera.get() != Some(camera)
                || !node.visibility.get()
                || !screen.contains(point)
                || node.node.size() == Vec2::ZERO
                || !node.node.contains_point(*node.transform, point)
                || node.clip.is_some_and(|clip| !clip.contains_point(point))
            {
                continue;
            }
            let Some((layout, block)) = node.text else {
                return Some(entity);
            };
            let inside = node.transform.try_inverse()?.transform_point2(point);
            let inside = inside - node.node.content_box().min;
            let run = layout
                .run_geometry
                .iter()
                .find(|run| run.bounds.contains(inside));
            let section = run.and_then(|run| block.entities().get(run.section_index as usize));
            return Some(section.map_or(entity, |section| section.entity));
        }
        None
    }
}

fn takes_press(element: &Element) -> bool {
    let control = matches!(
        element.kind,
        Kind::TextInput | Kind::Toggle | Kind::Select | Kind::Item | Kind::Slider
    );
    element.pressable() || control
}
