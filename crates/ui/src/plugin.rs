use std::collections::HashMap;

use accesskit::{Node as Access, Role, Toggled};
use bevy::a11y::AccessibilityNode;
use bevy::camera::visibility::VisibilitySystems;
use bevy::input::keyboard::KeyboardInput;
use bevy::input_focus::tab_navigation::{NavAction, TabGroup, TabIndex, TabNavigationPlugin};
use bevy::input_focus::{
    FocusCause, FocusLost, FocusedInput, InputFocus, InputFocusPlugin, InputFocusVisible,
};
use bevy::picking::hover::Hovered;
use bevy::picking::pointer::{PointerButton, PointerId};
use bevy::prelude::*;
use bevy::text::{
    EditableText, EditableTextSystems, FontSize, FontSource, FontWeight, LineBreak, LineHeight,
    TextCursorStyle, TextEdit, TextLayoutInfo,
};
use bevy::ui::{Checked, InteractionDisabled, OverrideClip, Pressed, UiSystems};
use bevy::ui_widgets::popover::{Popover, PopoverAlign, PopoverPlacement, PopoverSide};
use bevy::ui_widgets::{
    Activate, Button as Pressable, Checkbox, ControlOrientation, MenuAction, MenuButton, MenuEvent,
    MenuFocusState, MenuItem, MenuPopup, ScrollArea, ScrollIntoView, Scrollbar, ScrollbarThumb,
    SelectAllOnFocus, Slider, SliderRange, SliderStep, SliderThumb, SliderValue,
    TextInput as Editable, TrackClick, ValueChange,
};

use crate::element::{
    self, Align, Direction, Element, Justify, Kind, Length, Position, Scroll, Space, Value,
};
use crate::icon;
use crate::selection::{self, Selection};
use crate::theme::Theme;
use crate::tree::{Id, Tree};

/// Draws each `UiRoot`'s tree with Bevy UI, redrawing only what changed.
pub struct UiPlugin;

impl Plugin for UiPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<InputFocusPlugin>() {
            app.add_plugins(InputFocusPlugin);
        }
        if !app.is_plugin_added::<TabNavigationPlugin>() {
            app.add_plugins(TabNavigationPlugin);
        }
        app.add_message::<FollowLink>()
            .add_message::<Event>()
            .init_resource::<LastPress>()
            .init_resource::<Dragged>()
            .init_resource::<Selection>()
            .init_resource::<UiScale>()
            .add_systems(Startup, icon::load)
            .add_systems(
                PostUpdate,
                (
                    start,
                    read_typing,
                    grow_inputs,
                    show_state,
                    draw,
                    show_focus,
                    scroll_to_focus,
                    show_scrollbars,
                    show_tooltip,
                    skip_hidden,
                )
                    .chain()
                    .in_set(DrawUi)
                    .before(UiSystems::Prepare)
                    .before(VisibilitySystems::VisibilityPropagate),
            )
            .add_systems(PostUpdate, select_from_end.before(EditableTextSystems))
            .add_systems(
                PostUpdate,
                (show_caret, (selection::drag, selection::highlight).chain())
                    .after(UiSystems::PostLayout),
            )
            .add_observer(selection::press)
            .add_observer(selection::copy)
            .add_observer(note_press)
            .add_observer(undo_press)
            .add_observer(right_click)
            .add_observer(menu_key)
            .add_observer(drag)
            .add_observer(drop)
            .add_observer(activate)
            .add_observer(show_start)
            .add_observer(submit)
            .add_observer(toggle)
            .add_observer(slide)
            .add_observer(slider_released)
            .add_observer(open_select);
    }
}

/// Draws what changed in the trees, in `PostUpdate`.
#[derive(SystemSet, Clone, Debug, Eq, Hash, PartialEq)]
pub struct DrawUi;

/// Makes what isn't laid out invisible as well, since Tab only skips what's invisible.
fn skip_hidden(
    mut nodes: Query<(&Node, &mut Visibility), (Changed<Node>, Or<(With<UiRoot>, With<Draws>)>)>,
) {
    for (node, mut visibility) in &mut nodes {
        visibility.set_if_neq(match node.display {
            Display::None => Visibility::Hidden,
            _ => Visibility::Inherited,
        });
    }
}

/// A text input that loses focus goes back to showing the start of its text. Setting its scroll
/// offset wouldn't last, since Bevy queues edits then too, and each one scrolls to the caret.
fn show_start(lost: On<FocusLost>, mut inputs: Query<&mut EditableText>) {
    if let Ok(mut input) = inputs.get_mut(lost.event_target()) {
        input.queue_edit(TextEdit::TextStart(false));
    }
}

/// Selecting everything on focus ends at the start of the text, so that's the part that shows. Bevy
/// ends at the end, and scrolls there.
fn select_from_end(mut inputs: Query<&mut EditableText, With<SelectAllOnFocus>>) {
    for mut input in &mut inputs {
        let collapsed = input.editor().raw_selection().is_collapsed();
        let all = input.pending_edits.iter().position(|edit| match edit {
            TextEdit::SelectAll => true,
            TextEdit::SelectAllIfCollapsed => collapsed,
            _ => false,
        });
        if let Some(at) = all {
            let backward = [TextEdit::TextEnd(false), TextEdit::TextStart(true)];
            input.pending_edits.splice(at..=at, backward);
        }
    }
}

/// Bevy scrolls to the caret as an input gets the focus, at the width it had until then. One that got
/// wider with the focus would keep that offset, with the caret left of what shows.
fn show_caret(mut inputs: Query<(&mut EditableText, &TextLayoutInfo)>) {
    for (mut input, layout) in &mut inputs {
        if let Some((_, caret)) = layout.cursor
            && caret.min.x < input.viewport.offset.x
        {
            input.viewport.offset.x = caret.min.x.max(0.0);
        }
    }
}

/// A UI tree, drawn inside this entity's `Node`, which places it.
#[derive(Component)]
pub struct UiRoot {
    pub tree: Tree,
    pub theme: Theme,
    /// What images' `src` is joined to for loading: an asset path ending in `/`.
    pub assets: String,
    /// Where its elements come in Tab order: groups with lower numbers come first.
    pub tab_group: i32,
    /// Whether what's behind shows between its elements, instead of the theme's background.
    pub see_through: bool,
}

/// A link was followed. The client decides what its target means.
#[derive(Message)]
pub struct FollowLink {
    pub target: String,
}

/// Something happened to an element.
#[derive(Message, Clone, Debug, PartialEq)]
pub struct Event {
    pub root: Entity,
    pub element: Id,
    pub kind: EventKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum EventKind {
    /// A pressable element was pressed.
    Activate,
    /// A pressable element was right-clicked, or the menu key pressed on it, here in the window, in
    /// logical pixels.
    RightClick(Vec2),
    /// A draggable element is being dragged, `from` where it was pressed, in the window's logical
    /// pixels.
    Drag { from: Vec2, to: Vec2 },
    /// It was let go.
    Drop,
    /// A control's value changed: typing in a text input, or using a toggle, select or slider.
    Change(Value),
    /// A slider was let go, or moved without dragging, at this value.
    Settle(f32),
    /// Enter was pressed in a text input, which holds this text.
    Submit(String),
}

/// The entities drawing a root's elements.
#[derive(Component, Default)]
pub struct Drawn(HashMap<Id, Drawing>);

impl Drawn {
    /// The entity drawing the element, once drawn.
    pub fn entity(&self, id: Id) -> Option<Entity> {
        self.0.get(&id).map(|d| d.entity)
    }

    /// The entity with the `ScrollPosition` of an element that scrolls.
    pub fn scrolled(&self, id: Id) -> Option<Entity> {
        let drawing = self.0.get(&id)?;
        matches!(drawing.shape, Shape::Scroll(_)).then(|| drawing.parts[0])
    }

    /// The element whose children are drawn inside `holder`.
    fn holding(&self, holder: Entity) -> Option<Id> {
        self.0
            .iter()
            .find(|(_, d)| d.holder() == holder)
            .map(|(&id, _)| id)
    }
}

struct Drawing {
    entity: Entity,
    shape: Shape,
    /// Entities inside `entity` that draw parts of the element, as `Shape::parts` lists them.
    parts: Vec<Entity>,
}

impl Drawing {
    /// Where the element's children go.
    fn holder(&self) -> Entity {
        match self.shape {
            Shape::Scroll(_) => self.parts[1],
            Shape::Select => self.parts[1],
            _ => self.entity,
        }
    }
}

/// Which parts an element is drawn with.
#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Plain,
    /// The scrolling area, the box inside it holding the children, then a scrollbar for each axis.
    Scroll(Scroll),
    /// The box that shows the state, the text, then a switch's knob, inside the box.
    Toggle,
    /// The line, the part of it before the thumb, then the thumb. The first two only if rounded.
    Slider,
    /// The chosen item's text, then the popup list.
    Select,
    /// An item in a row: its icon, then its text.
    Choice,
}

impl Shape {
    fn of(tree: &Tree, id: Id) -> Shape {
        let element = tree.element(id);
        match (element.kind, element.scroll) {
            (Kind::Box, Some(scroll)) => Shape::Scroll(scroll),
            (Kind::Toggle, _) => Shape::Toggle,
            (Kind::Slider, _) => Shape::Slider,
            (Kind::Select, _) if !element.row => Shape::Select,
            (Kind::Item, _) if in_row(tree, id) => Shape::Choice,
            _ => Shape::Plain,
        }
    }

    fn parts(self, entity: Entity, theme: &Theme, commands: &mut Commands) -> Vec<Entity> {
        let mut part = |bundle: Node| commands.spawn((bundle, ChildOf(entity))).id();
        match self {
            Shape::Plain => vec![],
            Shape::Scroll(scroll) => {
                let content = part(Node::default());
                commands.entity(content).insert(ScrollArea);
                let inner = commands.spawn((Node::default(), ChildOf(content))).id();
                let mut parts = vec![content, inner];
                let axes = [
                    (Scroll::Vertical, ControlOrientation::Vertical, 2, 1),
                    (Scroll::Horizontal, ControlOrientation::Horizontal, 1, 2),
                ];
                for (axis, orientation, column, row) in axes {
                    if scroll != axis && scroll != Scroll::Both {
                        continue;
                    }
                    let bar = commands
                        .spawn((
                            Scrollbar::new(content, orientation, 16.0),
                            Node {
                                grid_column: GridPlacement::start(column),
                                grid_row: GridPlacement::start(row),
                                min_width: px(BAR),
                                min_height: px(BAR),
                                ..default()
                            },
                            ChildOf(entity),
                            children![(
                                ScrollbarThumb {
                                    border_radius: BorderRadius::all(px(BAR / 2.0)),
                                    ..default()
                                },
                                BackgroundColor(theme.color(element::Color::Muted)),
                            )],
                        ))
                        .id();
                    parts.push(bar);
                }
                parts
            }
            Shape::Toggle => {
                let mut parts = vec![part(Node::default()), part(Node::default())];
                parts.push(commands.spawn((Node::default(), ChildOf(parts[0]))).id());
                parts
            }
            Shape::Choice => vec![part(Node::default()), part(Node::default())],
            Shape::Slider => {
                let parts: Vec<_> = (0..3).map(|_| part(Node::default())).collect();
                commands.entity(parts[2]).insert(SliderThumb);
                parts
            }
            Shape::Select => {
                let label = part(Node::default());
                let popup = part(Node::default());
                let icon = part(hidden());
                let below = |side| PopoverPlacement {
                    side,
                    align: PopoverAlign::Start,
                    gap: theme.space(Space::Xxs),
                };
                commands.entity(popup).insert((
                    MenuPopup::default(),
                    ScrollArea,
                    Visibility::Hidden,
                    GlobalZIndex(SELECT_LAYER),
                    OverrideClip,
                    Popover {
                        positions: vec![below(PopoverSide::Bottom), below(PopoverSide::Top)],
                        window_margin: theme.space(Space::S),
                    },
                ));
                vec![label, popup, icon]
            }
        }
    }
}

/// A scrollbar's thickness, in pixels.
const BAR: f32 = 8.0;

/// How tall a select's open list gets before it scrolls, in pixels.
const LONGEST_LIST: f32 = 300.0;

/// A select's open list draws above all other UI.
const SELECT_LAYER: i32 = 100;

/// A slider thumb's width, in pixels.
const THUMB: f32 = 16.0;

/// How thick a rounded slider's line is, in pixels.
const LINE: f32 = 4.0;

/// How long an element is hovered before its tooltip shows, in seconds.
const TOOLTIP_DELAY: f32 = 0.5;

#[derive(Component)]
pub(crate) struct Draws {
    pub(crate) root: Entity,
    pub(crate) id: Id,
}

fn start(new: Query<(Entity, &UiRoot), Added<UiRoot>>, mut commands: Commands) {
    for (root, ui) in &new {
        commands.entity(root).insert((
            Drawn::default(),
            TabGroup::new(ui.tab_group),
            BackgroundColor(match ui.see_through {
                true => Color::NONE,
                false => ui.theme.color(element::Color::Background),
            }),
        ));
    }
}

/// What a drawn entity shows now, which drawing it again keeps.
#[derive(Default)]
struct Current {
    pressed: bool,
    hovered: bool,
    /// A text input's text.
    text: Option<String>,
    focused: bool,
}

fn draw(
    mut roots: Query<(Entity, &mut UiRoot, &mut Drawn)>,
    assets: Res<AssetServer>,
    states: Query<(Has<Pressed>, Option<&Hovered>, Option<&EditableText>)>,
    parents: Query<&ChildOf>,
    children: Query<&Children>,
    mut focus: ResMut<InputFocus>,
    mut commands: Commands,
) {
    for (root, mut ui, mut drawn) in &mut roots {
        let ui = &mut *ui;
        let mut changes = ui.tree.take_changes();
        let refocus = focus
            .get()
            .filter(|&f| {
                changes
                    .removed
                    .iter()
                    .any(|&id| drawn.entity(id) == Some(f))
            })
            .map(|focused| next_focus(&ui.tree, &drawn, focused, &parents, &children));
        for id in changes.removed {
            if let Some(drawing) = drawn.0.remove(&id) {
                commands.entity(drawing.entity).try_despawn();
            }
        }
        // A select shows its chosen item's text, so it's drawn again when its items change.
        let selects: Vec<Id> = changes
            .updated
            .iter()
            .chain(&changes.reordered)
            .flat_map(|&id| [Some(id), ui.tree.parent(id)])
            .flatten()
            .filter(|&id| ui.tree.element(id).kind == Kind::Select)
            .collect();
        // An item in a row looks chosen or not, by its select's value.
        let choices: Vec<Id> = selects
            .iter()
            .filter(|&&id| ui.tree.element(id).row)
            .flat_map(|&id| ui.tree.children(id))
            .copied()
            .collect();
        changes.updated.extend(selects);
        changes.updated.extend(choices);
        let mut stale = Vec::new();
        for &id in &changes.updated {
            let shape = Shape::of(&ui.tree, id);
            let drawing = drawn.0.entry(id).or_insert_with(|| {
                let entity = commands.spawn(Draws { root, id }).id();
                Drawing {
                    entity,
                    shape,
                    parts: shape.parts(entity, &ui.theme, &mut commands),
                }
            });
            if drawing.shape != shape {
                stale.append(&mut drawing.parts);
                drawing.shape = shape;
                drawing.parts = shape.parts(drawing.entity, &ui.theme, &mut commands);
                changes.reordered.insert(id);
            }
            let image = &ui.tree.element(id).src;
            let image = (!image.is_empty()).then(|| assets.load(format!("{}{image}", ui.assets)));
            let current = states.get(drawing.entity).map_or(
                Current::default(),
                |(pressed, hovered, text)| Current {
                    pressed,
                    hovered: hovered.is_some_and(Hovered::get),
                    text: text.map(|t| t.value().to_string()),
                    focused: focus.get() == Some(drawing.entity),
                },
            );
            draw_element(
                &mut commands,
                drawing,
                &ui.tree,
                &ui.theme,
                id,
                image,
                current,
            );
        }
        for parent in changes.reordered {
            let children: Vec<Entity> = ui
                .tree
                .children(parent)
                .iter()
                .map(|c| drawn.0[c].entity)
                .collect();
            commands
                .entity(drawn.0[&parent].holder())
                .replace_children(&children);
        }
        for part in stale {
            commands.entity(part).try_despawn();
        }
        let top = ui.tree.root();
        if changes.updated.contains(&top) {
            commands.entity(root).add_child(drawn.0[&top].entity);
        }
        match refocus {
            Some(Some(next)) => focus.set(drawn.0[&next].entity, FocusCause::Navigated),
            Some(None) => focus.clear(),
            None => {}
        }
    }
}

/// Where focus goes when the focused entity's element, or one holding it, is removed: to the
/// element now at the removed one's place among its parent's children, else the one before it, if
/// it can take focus. Runs before the removed entities are despawned.
fn next_focus(
    tree: &Tree,
    drawn: &Drawn,
    focused: Entity,
    parents: &Query<&ChildOf>,
    children: &Query<&Children>,
) -> Option<Id> {
    let mut gone = focused;
    loop {
        let &ChildOf(holder) = parents.get(gone).ok()?;
        let parent = drawn.holding(holder)?;
        if tree.contains(parent) {
            let index = children.get(holder).ok()?.iter().position(|e| e == gone)?;
            let siblings = tree.children(parent);
            let at = index.min(siblings.len().checked_sub(1)?);
            return [Some(at), at.checked_sub(1)]
                .into_iter()
                .flatten()
                .map(|i| siblings[i])
                .find(|&next| tree.element(next).focusable());
        }
        gone = drawn.entity(parent)?;
    }
}

#[derive(Clone, Copy, Default)]
struct Look {
    pressed: bool,
    hovered: bool,
    disabled: bool,
}

impl Look {
    fn shade(self, c: Color) -> Color {
        let c = match (self.pressed, self.hovered) {
            (true, _) => c.darker(0.15),
            (false, true) => c.lighter(0.06),
            (false, false) => c,
        };
        if self.disabled {
            c.with_alpha(c.alpha() * 0.5)
        } else {
            c
        }
    }
}

fn draw_element(
    commands: &mut Commands,
    drawing: &Drawing,
    tree: &Tree,
    theme: &Theme,
    id: Id,
    image: Option<Handle<Image>>,
    current: Current,
) {
    let element = tree.element(id);
    let kind = element.kind;
    let look = Look {
        pressed: current.pressed,
        hovered: current.hovered && !element.disabled,
        disabled: element.disabled,
    };
    let chosen = drawing.shape == Shape::Choice && is_chosen(tree, id);
    let font = TextFont {
        font: match kind {
            Kind::Icon => FontSource::family(icon::FAMILY),
            _ => theme.font(tree.font(id)),
        },
        font_size: FontSize::Px(theme.text_size(tree.font_size(id))),
        weight: match tree.bold(id) || chosen {
            true => FontWeight::BOLD,
            false => FontWeight::NORMAL,
        },
        ..default()
    };
    let words = (font, TextColor(look.shade(text_color(tree, theme, id))));
    let inline = tree
        .parent(id)
        .is_some_and(|p| tree.element(p).kind == Kind::Text);
    let node = match drawing.shape {
        Shape::Scroll(scroll) => {
            let (outer, area, inner) = scroll_nodes(node(element, theme), scroll);
            commands.entity(drawing.parts[0]).insert(area);
            commands.entity(drawing.parts[1]).insert(inner);
            outer
        }
        Shape::Choice => Node {
            flex_direction: FlexDirection::Row,
            flex_grow: 1.0,
            flex_basis: px(0),
            column_gap: px(theme.space(Space::S)),
            padding: UiRect::axes(px(theme.space(Space::S)), px(theme.space(Space::Xs))),
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            border_radius: BorderRadius::all(px(theme.control_radius)),
            ..default()
        },
        _ => node(element, theme),
    };
    draw_parts(commands, drawing, tree, theme, id, look, &words);
    let fill = match element.background {
        None if element.quiet && (look.pressed || look.hovered) => {
            theme.color(element::Color::Raised)
        }
        None if element.quiet => Color::NONE,
        None if chosen => theme.color(element::Color::Line),
        None if drawing.shape == Shape::Choice => Color::NONE,
        _ => background(element, theme),
    };
    let words_inside = matches!(kind, Kind::Text | Kind::Button | Kind::Link)
        || (kind == Kind::Item && drawing.shape != Shape::Choice);
    // A quiet element's fill is what shows it's hovered.
    let fill_look = Look {
        hovered: look.hovered && !element.quiet,
        ..look
    };
    let mut entity = commands.entity(drawing.entity);
    if inline {
        entity.insert(TextSpan::new(element.words()));
    } else {
        entity.insert((
            node,
            BackgroundColor(fill_look.shade(fill)),
            BorderColor::all(element.border_color.map_or(Color::NONE, |c| theme.color(c))),
        ));
        if words_inside {
            entity.insert(Text::new(element.text.clone()));
        }
        if kind == Kind::Item {
            entity.insert(TextLayout::no_wrap());
        }
        if element.break_words {
            entity.insert(TextLayout::linebreak(LineBreak::WordOrCharacter));
        }
        let fill = fill_look.shade(fill);
        let mut shadows = vec![];
        if element.shadow {
            shadows.push(ShadowStyle {
                color: Color::BLACK.with_alpha(0.25),
                x_offset: px(0),
                y_offset: px(8),
                spread_radius: px(0),
                blur_radius: px(24),
            });
        }
        // Bevy fills only up to the border's inner edge, so on rounded corners what's behind shows
        // through between the two. This puts the fill under half of the border as well.
        if let Some(border) = element.border.filter(|_| fill.is_fully_opaque()) {
            shadows.push(ShadowStyle {
                color: fill,
                x_offset: px(0),
                y_offset: px(0),
                spread_radius: px(-theme.space(border)),
                blur_radius: px(0.25),
            });
        }
        if shadows.is_empty() {
            entity.remove::<BoxShadow>();
        } else {
            entity.insert(BoxShadow(shadows));
        }
    }
    if inline || words_inside || matches!(kind, Kind::TextInput | Kind::Icon) {
        entity.insert(words);
    }
    match kind {
        Kind::TextInput => {
            let [red, green, blue] = theme.selection;
            entity.insert((
                Editable,
                TextCursorStyle {
                    color: theme.color(element::Color::Foreground),
                    selection_color: Color::srgb_u8(red, green, blue),
                    ..default()
                },
            ));
            // Text set from code doesn't replace what's being typed.
            let value = element.value.text().to_string();
            match current.text {
                None => {
                    let layout = match element.lines > 1 {
                        true => TextLayout::linebreak(LineBreak::WordOrCharacter),
                        false => TextLayout::no_wrap(),
                    };
                    entity.insert((EditableText::new(value), layout));
                }
                Some(shown) if !current.focused && shown != value => {
                    entity.entry::<EditableText>().and_modify(move |mut text| {
                        text.editor_mut().set_text(&value);
                        text.queue_edit(TextEdit::TextStart(false));
                    });
                }
                Some(_) => {}
            }
            if element.select_all_on_focus {
                entity.insert(SelectAllOnFocus);
            } else {
                entity.remove::<SelectAllOnFocus>();
            }
        }
        Kind::Icon => {
            entity.insert((
                Text::new(element.icon.map(|i| i.glyph()).unwrap_or_default()),
                LineHeight::RelativeToFont(1.0),
            ));
        }
        Kind::Image => {
            entity.insert(ImageNode::new(image.unwrap_or_default()));
        }
        Kind::Toggle => {
            entity.insert(Checkbox);
            // `Checkbox` reads its state from `Checked`.
            if element.checked {
                entity.insert(Checked);
            } else {
                entity.remove::<Checked>();
            }
        }
        Kind::Slider => {
            // Without a step, arrow keys move a hundredth of the range.
            let step = if element.step > 0.0 {
                element.step
            } else {
                (element.max - element.min) / 100.0
            };
            entity.insert((
                Slider {
                    track_click: TrackClick::Snap,
                    ..default()
                },
                SliderValue(slider_value(element)),
                SliderRange::new(element.min, element.max),
                SliderStep(step),
            ));
        }
        Kind::Select if !element.row => {
            entity.insert(MenuButton);
        }
        Kind::Item if drawing.shape != Shape::Choice => {
            entity.insert(MenuItem);
        }
        _ => {}
    }
    // After `Checkbox`, `Slider`, `MenuButton` and `MenuItem`, which bring roles of their own.
    if let Some(access) = access(tree, id) {
        entity.insert(AccessibilityNode(access));
    }
    // A select's button is pressed to open it.
    let opens = drawing.shape == Shape::Select;
    if element.pressable() || opens || drawing.shape == Shape::Choice {
        entity.insert(Pressable);
    } else {
        entity.remove::<Pressable>();
    }
    if element.pressable()
        || opens
        || matches!(kind, Kind::Toggle | Kind::Item)
        || !element.tooltip.is_empty()
    {
        // Resetting it would redraw a hovered element every frame.
        entity.insert_if_new(Hovered::default());
    } else {
        entity.remove::<Hovered>();
    }
    if element.focusable() && !(kind == Kind::Select && element.row) {
        entity.insert(TabIndex(0));
    } else {
        entity.remove::<TabIndex>();
    }
    if element.disabled {
        entity.insert(InteractionDisabled);
    } else {
        entity.remove::<InteractionDisabled>();
    }
}

/// Draws the parts inside a toggle, slider or select.
fn draw_parts(
    commands: &mut Commands,
    drawing: &Drawing,
    tree: &Tree,
    theme: &Theme,
    id: Id,
    look: Look,
    words: &(TextFont, TextColor),
) {
    let element = tree.element(id);
    match drawing.shape {
        Shape::Toggle => {
            let accent = theme.color(element::Color::Accent);
            let fill = if element.checked { accent } else { Color::NONE };
            let (track, knob) = if theme.rounded {
                switch(element.checked)
            } else {
                (
                    check_box(theme, theme.text_size(tree.font_size(id))),
                    hidden(),
                )
            };
            let (edge, knob_fill) = match (theme.rounded, element.checked) {
                (false, _) => (theme.color(tree.color(id)), Color::NONE),
                (true, false) => (
                    theme.color(element::Color::Muted),
                    theme.color(element::Color::Foreground),
                ),
                (true, true) => (accent, theme.color(element::Color::Background)),
            };
            commands.entity(drawing.parts[0]).insert((
                track,
                BackgroundColor(look.shade(fill)),
                BorderColor::all(look.shade(edge)),
            ));
            let text = match element.text.is_empty() {
                true => hidden(),
                false => Node::default(),
            };
            commands.entity(drawing.parts[1]).insert((
                text,
                Text::new(element.text.clone()),
                words.clone(),
            ));
            commands
                .entity(drawing.parts[2])
                .insert((knob, BackgroundColor(look.shade(knob_fill))));
        }
        Shape::Slider => {
            let span = element.max - element.min;
            let at = if span > 0.0 {
                (slider_value(element) - element.min) / span
            } else {
                0.0
            };
            let line = |width| match theme.rounded {
                true => Node {
                    position_type: PositionType::Absolute,
                    width: percent(width * 100.0),
                    height: px(LINE),
                    top: px((THUMB - LINE) / 2.0),
                    border_radius: BorderRadius::MAX,
                    ..default()
                },
                false => hidden(),
            };
            commands.entity(drawing.parts[0]).insert((
                line(1.0),
                BackgroundColor(look.shade(theme.color(element::Color::Line))),
            ));
            commands.entity(drawing.parts[1]).insert((
                line(at),
                BackgroundColor(look.shade(theme.color(element::Color::Accent))),
            ));
            let (radius, fill) = match theme.rounded {
                true => (BorderRadius::MAX, element::Color::Foreground),
                false => (
                    BorderRadius::all(px(theme.space(Space::Xs))),
                    element::Color::Accent,
                ),
            };
            // The thumb travels the track's width less its own, as `Slider` expects.
            commands.entity(drawing.parts[2]).insert((
                Node {
                    position_type: PositionType::Absolute,
                    width: px(THUMB),
                    height: percent(100),
                    left: percent(at * 100.0),
                    margin: UiRect::left(px(-THUMB * at)),
                    border_radius: radius,
                    ..default()
                },
                BackgroundColor(look.shade(theme.color(fill))),
            ));
        }
        Shape::Choice => {
            commands
                .entity(drawing.parts[0])
                .insert(icon_part(element, words));
            commands
                .entity(drawing.parts[1])
                .insert((Text::new(element.text.clone()), words.clone()));
        }
        Shape::Select => {
            commands
                .entity(drawing.parts[0])
                .insert((Text::new(chosen_text(tree, id)), words.clone()));
            commands
                .entity(drawing.parts[2])
                .insert(icon_part(element, words));
            commands.entity(drawing.parts[1]).insert((
                Node {
                    position_type: PositionType::Absolute,
                    flex_direction: FlexDirection::Column,
                    min_width: percent(100),
                    max_height: px(LONGEST_LIST),
                    overflow: Overflow::scroll_y(),
                    padding: match theme.rounded {
                        true => UiRect::all(px(theme.space(Space::Xs))),
                        false => UiRect::vertical(px(theme.space(Space::Xs))),
                    },
                    border: UiRect::all(px(if theme.rounded { 1 } else { 0 })),
                    border_radius: BorderRadius::all(px(theme.list_radius)),
                    ..default()
                },
                BackgroundColor(theme.color(element::Color::Surface)),
                BorderColor::all(theme.color(element::Color::Line)),
            ));
        }
        Shape::Plain | Shape::Scroll(_) => {}
    }
}

/// The icon beside an element's text.
fn icon_part(element: &Element, (font, color): &(TextFont, TextColor)) -> impl Bundle {
    let glyph = element.icon.map(|i| i.glyph());
    (
        glyph.map_or(hidden(), |_| Node::default()),
        Text::new(glyph.unwrap_or_default()),
        TextFont {
            font: FontSource::family(icon::FAMILY),
            weight: FontWeight::NORMAL,
            ..font.clone()
        },
        *color,
        LineHeight::RelativeToFont(1.0),
    )
}

fn hidden() -> Node {
    Node {
        display: Display::None,
        ..default()
    }
}

fn check_box(theme: &Theme, size: f32) -> Node {
    Node {
        width: px(size),
        height: px(size),
        border: UiRect::all(px(theme.space(Space::Xxs))),
        border_radius: BorderRadius::all(px(theme.space(Space::Xs))),
        ..default()
    }
}

/// A switch's track, and the knob in it.
fn switch(on: bool) -> (Node, Node) {
    let track = Node {
        width: px(44),
        height: px(26),
        flex_shrink: 0.0,
        padding: UiRect::all(px(3)),
        border: UiRect::all(px(1)),
        border_radius: BorderRadius::MAX,
        justify_content: match on {
            true => JustifyContent::FlexEnd,
            false => JustifyContent::FlexStart,
        },
        ..default()
    };
    let knob = Node {
        width: px(18),
        height: px(18),
        border_radius: BorderRadius::MAX,
        ..default()
    };
    (track, knob)
}

/// Whether an item is in a select that shows its items in a row.
fn in_row(tree: &Tree, id: Id) -> bool {
    tree.parent(id).is_some_and(|p| tree.element(p).row)
}

fn is_chosen(tree: &Tree, id: Id) -> bool {
    tree.parent(id)
        .is_some_and(|p| tree.element(p).value == tree.element(id).value)
}

pub(crate) fn slider_value(element: &Element) -> f32 {
    element.value.number().clamp(element.min, element.max)
}

/// The text of a select's chosen item.
pub(crate) fn chosen_text(tree: &Tree, id: Id) -> &str {
    let value = &tree.element(id).value;
    tree.children(id)
        .iter()
        .map(|&item| tree.element(item))
        .find(|item| item.value == *value)
        .map_or("", |item| &item.text)
}

/// What assistive technology is told about the element. `None` leaves what Bevy gives, as for a
/// text input.
fn access(tree: &Tree, id: Id) -> Option<Access> {
    let element = tree.element(id);
    let mut access = Access::new(role(tree, id)?);
    let label = label(tree, id);
    if !label.is_empty() {
        access.set_label(label);
    }
    if let Some(heading) = element.heading {
        access.set_level(heading as usize + 1);
    }
    if element.disabled {
        access.set_disabled();
    }
    match element.kind {
        Kind::Toggle => access.set_toggled(if element.checked {
            Toggled::True
        } else {
            Toggled::False
        }),
        Kind::Slider => {
            access.set_numeric_value(slider_value(element).into());
            access.set_min_numeric_value(element.min.into());
            access.set_max_numeric_value(element.max.into());
        }
        Kind::Select => access.set_value(chosen_text(tree, id)),
        Kind::Item if in_row(tree, id) => access.set_toggled(is_chosen(tree, id).into()),
        _ => {}
    }
    Some(access)
}

pub(crate) fn role(tree: &Tree, id: Id) -> Option<Role> {
    let element = tree.element(id);
    match element.kind {
        Kind::Box if element.pressable() => Some(Role::Button),
        Kind::Box => Some(Role::GenericContainer),
        Kind::Text if element.heading.is_some() => Some(Role::Heading),
        Kind::Text => Some(Role::Paragraph),
        Kind::Span | Kind::Break | Kind::Icon => None,
        Kind::Button => Some(Role::Button),
        Kind::Link => Some(Role::Link),
        Kind::TextInput => None,
        Kind::Image => Some(Role::Image),
        Kind::Toggle => Some(Role::CheckBox),
        Kind::Select if element.row => Some(Role::RadioGroup),
        Kind::Select => Some(Role::ComboBox),
        Kind::Item if in_row(tree, id) => Some(Role::RadioButton),
        Kind::Item => Some(Role::MenuItem),
        Kind::Slider => Some(Role::Slider),
    }
}

/// An element's words, with a `Text`'s spans and links joined, or its tooltip if it has none.
pub(crate) fn label(tree: &Tree, id: Id) -> String {
    let element = tree.element(id);
    let own = element.text.clone();
    let words = match element.kind {
        Kind::Select => own,
        _ => tree
            .children(id)
            .iter()
            .fold(own, |words, &child| words + tree.element(child).words()),
    };
    if words.is_empty() {
        element.tooltip.clone()
    } else {
        words
    }
}

fn node(element: &Element, theme: &Theme) -> Node {
    let space = |s: Option<Space>| px(s.map_or(0.0, |s| theme.space(s)));
    let default_padding = match element.kind {
        Kind::Select if element.row => Some(Space::Xxs),
        Kind::Button | Kind::TextInput | Kind::Select => Some(Space::S),
        Kind::Item => Some(Space::Xs),
        _ => None,
    };
    let (default_width, default_height) = match element.kind {
        Kind::Slider => (Some(Length::Px(160.0)), Some(Length::Px(THUMB))),
        _ => (None, None),
    };
    let (default_direction, default_gap, default_align) = match element.kind {
        Kind::Toggle if element.text.is_empty() => (Direction::Horizontal, None, Align::Center),
        Kind::Toggle => (Direction::Horizontal, Some(Space::S), Align::Center),
        Kind::Select if element.row => (Direction::Horizontal, None, Align::Stretch),
        Kind::Select if element.icon.is_some() => {
            (Direction::Horizontal, Some(Space::Xs), Align::Center)
        }
        _ => (Direction::Vertical, None, Align::Stretch),
    };
    let default_radius = match element.kind {
        Kind::Button | Kind::TextInput | Kind::Select | Kind::Slider => {
            Some(Space::Px(theme.control_radius))
        }
        _ => None,
    };
    let gap = space(element.gap.or(default_gap));
    Node {
        flex_direction: match element.direction.unwrap_or(default_direction) {
            // With room between them, a toggle's text comes first and its switch last.
            Direction::Horizontal
                if element.kind == Kind::Toggle && element.justify == Some(Justify::Between) =>
            {
                FlexDirection::RowReverse
            }
            Direction::Horizontal => FlexDirection::Row,
            Direction::Vertical => FlexDirection::Column,
        },
        row_gap: gap,
        column_gap: gap,
        padding: UiRect::all(space(element.padding.or(default_padding))),
        margin: UiRect::all(space(element.margin)),
        position_type: match element.position {
            Some(Position::Absolute) => PositionType::Absolute,
            Some(Position::Relative) | None => PositionType::Relative,
        },
        top: length(element.top),
        left: length(element.left),
        right: length(element.right),
        bottom: length(element.bottom),
        width: length(element.width.or(default_width)),
        height: length(element.height.or(default_height)),
        align_items: match element.align.unwrap_or(default_align) {
            Align::Start => AlignItems::FlexStart,
            Align::Center => AlignItems::Center,
            Align::End => AlignItems::FlexEnd,
            Align::Stretch => AlignItems::Stretch,
        },
        justify_content: match element.justify {
            Some(Justify::Start) | None => JustifyContent::FlexStart,
            Some(Justify::Center) => JustifyContent::Center,
            Some(Justify::End) => JustifyContent::FlexEnd,
            Some(Justify::Between) => JustifyContent::SpaceBetween,
        },
        display: match element.hidden {
            true => Display::None,
            false => Display::Flex,
        },
        flex_grow: if element.grow { 1.0 } else { 0.0 },
        flex_basis: if element.grow { px(0) } else { Val::Auto },
        min_width: match element.kind {
            Kind::TextInput if element.grow => px(0),
            _ => Val::Auto,
        },
        border: UiRect::all(space(element.border)),
        border_radius: BorderRadius::all(space(element.radius.or(default_radius))),
        ..default()
    }
}

/// Splits a scrolling box's node in three: the outer one places and frames it, with a grid that
/// puts the scrollbars beside and below the scrolling area, and the inner one, in the area, lays out
/// its children. The inner one grows with its children, so they keep their size instead of
/// shrinking to fit the area.
fn scroll_nodes(node: Node, scroll: Scroll) -> (Node, Node, Node) {
    let fill = || {
        GridTrack::minmax(
            MinTrackSizingFunction::Px(0.0),
            MaxTrackSizingFunction::Fraction(1.0),
        )
    };
    let edges = [node.top, node.bottom, node.left, node.right];
    let fixed = node.position_type == PositionType::Absolute && !edges.contains(&Val::Auto);
    let (position_type, edge) = match fixed {
        true => (PositionType::Absolute, px(0)),
        false => (PositionType::Relative, Val::Auto),
    };
    let area = Node {
        // The content can't change a size set by its edges. Taffy would still ask for the content's
        // own size, in more ways than it remembers answers for, and lay it all out again each time.
        position_type,
        top: edge,
        bottom: edge,
        left: edge,
        right: edge,
        overflow: match scroll {
            Scroll::Vertical => Overflow::scroll_y(),
            Scroll::Horizontal => Overflow::scroll_x(),
            Scroll::Both => Overflow::scroll(),
        },
        // The inner node fills the area across the axis that doesn't scroll.
        flex_direction: match scroll {
            Scroll::Horizontal => FlexDirection::Row,
            _ => FlexDirection::Column,
        },
        align_items: match scroll {
            Scroll::Both => AlignItems::FlexStart,
            _ => AlignItems::Stretch,
        },
        grid_column: GridPlacement::start(1),
        grid_row: GridPlacement::start(1),
        ..default()
    };
    let inner = Node {
        flex_direction: node.flex_direction,
        row_gap: node.row_gap,
        column_gap: node.column_gap,
        padding: node.padding,
        align_items: node.align_items,
        justify_content: node.justify_content,
        min_width: percent(100),
        min_height: percent(100),
        flex_shrink: 0.0,
        ..default()
    };
    let outer = Node {
        display: match node.display {
            Display::None => Display::None,
            _ => Display::Grid,
        },
        grid_template_columns: vec![fill(), GridTrack::auto()],
        grid_template_rows: vec![fill(), GridTrack::auto()],
        padding: UiRect::ZERO,
        row_gap: Val::ZERO,
        column_gap: Val::ZERO,
        ..node
    };
    (outer, area, inner)
}

fn length(length: Option<Length>) -> Val {
    match length {
        None | Some(Length::Auto) => Val::Auto,
        Some(Length::Fill) => percent(100),
        Some(Length::Px(n)) => px(n),
        Some(Length::Percent(n)) => percent(n),
    }
}

fn background(element: &Element, theme: &Theme) -> Color {
    let default = match element.kind {
        Kind::Button => Some(element::Color::Accent),
        Kind::Slider if theme.rounded => None,
        Kind::TextInput | Kind::Select | Kind::Item | Kind::Slider => Some(element::Color::Surface),
        _ => None,
    };
    element
        .background
        .or(default)
        .map_or(Color::NONE, |c| theme.color(c))
}

/// Links are accent-colored, and buttons take the theme's button text, unless they set a color.
fn text_color(tree: &Tree, theme: &Theme, id: Id) -> Color {
    let element = tree.element(id);
    match (element.kind, element.color, theme.button_text) {
        (Kind::Link, None, _) => theme.color(element::Color::Accent),
        (Kind::Button, None, Some([r, g, b])) => Color::srgb_u8(r, g, b),
        _ => theme.color(tree.color(id)),
    }
}

/// Writes what's typed into the focused text input's `value`. Only a focused input is read, as
/// only typing changes its text then, and text set from code waits for it to lose focus.
fn read_typing(
    mut roots: Query<&mut UiRoot>,
    focus: Res<InputFocus>,
    inputs: Query<(&Draws, &EditableText), Changed<EditableText>>,
    mut events: MessageWriter<Event>,
) {
    let Some((draws, typed)) = focus.get().and_then(|f| inputs.get(f).ok()) else {
        return;
    };
    let Ok(mut ui) = roots.get_mut(draws.root) else {
        return;
    };
    let typed = typed.value().to_string();
    if ui.tree.element(draws.id).value.text() != typed {
        let value = Value::Text(typed);
        ui.tree.update(draws.id, |e| e.value = value.clone());
        events.write(Event {
            root: draws.root,
            element: draws.id,
            kind: EventKind::Change(value),
        });
    }
}

/// Makes text inputs that wrap as tall as their text, up to their most lines.
fn grow_inputs(roots: Query<&UiRoot>, mut inputs: Query<(&Draws, &mut EditableText)>) {
    for (draws, mut input) in &mut inputs {
        let most = match roots.get(draws.root) {
            Ok(ui) if ui.tree.contains(draws.id) => ui.tree.element(draws.id).lines,
            _ => continue,
        };
        // It has no layout in the frame after a change.
        let Some(lines) = input.editor().try_layout().map(|layout| layout.len()) else {
            continue;
        };
        let lines = Some(lines.clamp(1, most.max(1) as usize) as f32);
        if input.visible_lines != lines {
            input.visible_lines = lines;
        }
    }
}

/// Draws what's hovered or pressed again, in the frame it changes and before what pressing does,
/// so it and its parts show the new look.
fn show_state(
    changed: Query<Entity, Or<(Added<Pressed>, Changed<Hovered>)>>,
    mut released: RemovedComponents<Pressed>,
    drawn: Query<&Draws>,
    mut roots: Query<&mut UiRoot>,
) {
    for entity in changed.iter().chain(released.read()) {
        if let Ok(draws) = drawn.get(entity)
            && let Ok(mut ui) = roots.get_mut(draws.root)
            && ui.tree.contains(draws.id)
        {
            ui.tree.update(draws.id, |_| {});
        }
    }
}

/// Marks what has focus while focus is shown, as after Tab: an outline around a box, or a
/// highlight behind an inline link, which can't have an outline.
fn show_focus(
    focus: Res<InputFocus>,
    visible: Res<InputFocusVisible>,
    marked: Query<Entity, Or<(With<Outline>, With<TextBackgroundColor>)>>,
    drawn: Query<(&Draws, Has<Node>)>,
    roots: Query<&UiRoot>,
    mut commands: Commands,
) {
    if !focus.is_changed() && !visible.is_changed() {
        return;
    }
    for entity in &marked {
        commands
            .entity(entity)
            .remove::<(Outline, TextBackgroundColor)>();
    }
    let Some(entity) = focus.get().filter(|_| visible.0) else {
        return;
    };
    let Ok((draws, boxed)) = drawn.get(entity) else {
        return;
    };
    let Ok(ui) = roots.get(draws.root) else {
        return;
    };
    let accent = ui.theme.color(element::Color::Accent);
    if boxed {
        commands.entity(entity).insert(Outline {
            width: px(2),
            offset: px(2),
            color: accent,
        });
    } else {
        commands
            .entity(entity)
            .insert(TextBackgroundColor(accent.with_alpha(0.3)));
    }
}

/// Hides a scrollbar while its area's content fits, keeping its space so nothing moves when it
/// shows.
fn show_scrollbars(
    mut bars: Query<(&Scrollbar, &ChildOf, &mut Visibility)>,
    drawn: Query<(), With<Draws>>,
    areas: Query<&ComputedNode>,
) {
    for (bar, &ChildOf(scrolling), mut visibility) in &mut bars {
        let Ok(area) = areas.get(bar.target) else {
            continue;
        };
        if !drawn.contains(scrolling) {
            continue;
        }
        let overflow = area.content_size() - area.size();
        let overflows = match bar.orientation {
            ControlOrientation::Vertical => overflow.y > 0.5,
            ControlOrientation::Horizontal => overflow.x > 0.5,
        };
        let shown = if overflows {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        visibility.set_if_neq(shown);
    }
}

#[derive(Component)]
struct Tooltip;

/// Shows the hovered element's tooltip once it's been hovered a moment, until it's pressed,
/// right-clicked, dragged or left.
fn show_tooltip(
    (time, dragged): (Res<Time>, Res<Dragged>),
    mut events: MessageReader<Event>,
    hovered: Query<(Entity, &Hovered, &Draws, Has<Pressed>)>,
    (roots, placed): (Query<&UiRoot>, Query<(&ComputedNode, &UiGlobalTransform)>),
    shown: Query<Entity, With<Tooltip>>,
    mut over: Local<Option<(Entity, f32)>>,
    mut commands: Commands,
) {
    let on = hovered
        .iter()
        .find_map(|(entity, hovered, draws, pressed)| {
            let ui = roots.get(draws.root).ok()?;
            let shows =
                hovered.get() && !pressed && dragged.0.is_none() && ui.tree.contains(draws.id);
            let tooltip = shows.then(|| &ui.tree.element(draws.id).tooltip)?;
            (!tooltip.is_empty()).then_some((entity, draws.root, &ui.theme, tooltip))
        });
    let before = *over;
    *over = on.map(|(entity, ..)| match before {
        Some((last, seconds)) if last == entity => (entity, seconds + time.delta_secs()),
        _ => (entity, 0.0),
    });
    let mut clicked = events.read().map(|event| &event.kind);
    if let Some((_, seconds)) = &mut *over
        && clicked.any(|kind| matches!(kind, EventKind::RightClick(_)))
    {
        // Not again until it's left.
        *seconds = f32::NEG_INFINITY;
    }
    let due = over.is_some_and(|(_, seconds)| seconds >= TOOLTIP_DELAY);
    let moved = before.map(|(entity, _)| entity) != over.map(|(entity, _)| entity);
    if !due || moved {
        for tooltip in &shown {
            commands.entity(tooltip).try_despawn();
        }
    }
    let Some((entity, root, theme, tooltip)) = on.filter(|_| due && shown.is_empty()) else {
        return;
    };
    let Ok([(node, at), (root_node, root_at)]) = placed.get_many([entity, root]) else {
        return;
    };
    let corner = |node: &ComputedNode, at: &UiGlobalTransform| at.translation - node.size() / 2.0;
    let scale = node.inverse_scale_factor();
    let left_top = (corner(node, at) - corner(root_node, root_at)) * scale;
    let size = node.size() * scale;
    // It isn't a child of the element itself, since Bevy doesn't lay out what's in a text.
    let over = commands
        .spawn((
            Tooltip,
            Node {
                position_type: PositionType::Absolute,
                left: px(left_top.x),
                top: px(left_top.y),
                width: px(size.x),
                height: px(size.y),
                ..default()
            },
            Pickable::IGNORE,
            ChildOf(root),
        ))
        .id();
    let placed = |side, align| PopoverPlacement {
        side,
        align,
        gap: theme.space(Space::S),
    };
    commands.spawn((
        Node {
            position_type: PositionType::Absolute,
            padding: UiRect::axes(px(theme.space(Space::M)), px(theme.space(Space::S))),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(theme.space(Space::M))),
            ..default()
        },
        BackgroundColor(theme.color(element::Color::Raised)),
        BorderColor::all(theme.color(element::Color::Line)),
        GlobalZIndex(SELECT_LAYER),
        OverrideClip,
        Pickable::IGNORE,
        Popover {
            positions: vec![
                placed(PopoverSide::Bottom, PopoverAlign::Center),
                placed(PopoverSide::Bottom, PopoverAlign::End),
                placed(PopoverSide::Bottom, PopoverAlign::Start),
                placed(PopoverSide::Top, PopoverAlign::Center),
            ],
            window_margin: theme.space(Space::S),
        },
        ChildOf(over),
        children![(
            Text::new(tooltip.clone()),
            TextLayout::no_wrap(),
            TextFont {
                font: theme.font(element::Font::Text),
                font_size: FontSize::Px(theme.text_size(element::TextSize::M)),
                ..default()
            },
            TextColor(theme.color(element::Color::Foreground)),
            Pickable::IGNORE,
        )],
    ));
}

/// Scrolls what takes focus into view.
fn scroll_to_focus(focus: Res<InputFocus>, mut commands: Commands) {
    if let Some(entity) = focus.get().filter(|_| focus.is_changed()) {
        commands.trigger(ScrollIntoView { entity });
    }
}

/// The mouse button pressed last.
#[derive(Resource, Default)]
struct LastPress(Option<PointerButton>);

/// What's being dragged.
#[derive(Resource, Default)]
struct Dragged(Option<Entity>);

/// How far a press moves before it's a drag, in logical pixels. Pulling a controller's trigger
/// jerks its pointer.
const DRAG: f32 = 8.0;
const CONTROLLER_DRAG: f32 = 24.0;

fn note_press(press: On<PointerPress>, mut last: ResMut<LastPress>, mut dragged: ResMut<Dragged>) {
    last.0 = Some(press.button);
    if press.button == PointerButton::Primary {
        dragged.0 = None;
    }
}

/// Bevy presses buttons with any mouse button. Undone right away, it neither shows nor activates.
fn undo_press(
    pressed: On<Add<Pressed>>,
    last: Res<LastPress>,
    drawn: Query<(), With<Draws>>,
    mut commands: Commands,
) {
    let other = last
        .0
        .is_some_and(|button| button != PointerButton::Primary);
    if other && drawn.contains(pressed.entity) {
        commands.entity(pressed.entity).remove::<Pressed>();
    }
}

fn right_click(
    click: On<PointerClick>,
    buttons: Query<&Draws, (With<Pressable>, Without<InteractionDisabled>)>,
    mut events: MessageWriter<Event>,
) {
    if let Ok(draws) = buttons.get(click.entity)
        && click.button == PointerButton::Secondary
    {
        events.write(Event {
            root: draws.root,
            element: draws.id,
            kind: EventKind::RightClick(click.pointer.position),
        });
    }
}

/// The menu key, or Shift+F10, does what a right-click does.
fn menu_key(
    input: On<FocusedInput<KeyboardInput>>,
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Query<
        (&Draws, &ComputedNode, &UiGlobalTransform),
        (With<Pressable>, Without<InteractionDisabled>),
    >,
    mut events: MessageWriter<Event>,
) {
    let key = &input.input;
    let asks = match key.key_code {
        KeyCode::ContextMenu => true,
        KeyCode::F10 => keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]),
        _ => false,
    };
    if asks
        && key.state.is_pressed()
        && !key.repeat
        && let Ok((draws, node, transform)) = buttons.get(input.focused_entity)
    {
        events.write(Event {
            root: draws.root,
            element: draws.id,
            kind: EventKind::RightClick(transform.translation * node.inverse_scale_factor()),
        });
    }
}

fn drag(
    drag: On<PointerDrag>,
    drawn: Query<&Draws, Without<InteractionDisabled>>,
    roots: Query<&UiRoot>,
    mut dragged: ResMut<Dragged>,
    mut events: MessageWriter<Event>,
    mut commands: Commands,
) {
    let Ok(draws) = drawn.get(drag.entity) else {
        return;
    };
    let draggable = roots
        .get(draws.root)
        .is_ok_and(|ui| ui.tree.contains(draws.id) && ui.tree.element(draws.id).draggable);
    if !draggable || drag.button != PointerButton::Primary {
        return;
    }
    if dragged.0.is_none() {
        let least = match drag.pointer.id {
            PointerId::Custom(_) => CONTROLLER_DRAG,
            _ => DRAG,
        };
        if drag.distance.length() < least {
            return;
        }
        dragged.0 = Some(drag.entity);
        // Letting go of what isn't pressed doesn't activate it.
        commands.entity(drag.entity).remove::<Pressed>();
    }
    if dragged.0 == Some(drag.entity) {
        let to = drag.pointer.position;
        events.write(Event {
            root: draws.root,
            element: draws.id,
            kind: EventKind::Drag {
                from: to - drag.distance,
                to,
            },
        });
    }
}

fn drop(
    end: On<PointerDragEnd>,
    drawn: Query<&Draws>,
    mut dragged: ResMut<Dragged>,
    mut events: MessageWriter<Event>,
) {
    if end.button == PointerButton::Primary
        && dragged.0 == Some(end.entity)
        && let Ok(draws) = drawn.get(end.entity)
    {
        dragged.0 = None;
        events.write(Event {
            root: draws.root,
            element: draws.id,
            kind: EventKind::Drop,
        });
    }
}

fn activate(
    activate: On<Activate>,
    drawn: Query<&Draws>,
    mut roots: Query<&mut UiRoot>,
    mut follow: MessageWriter<FollowLink>,
    mut events: MessageWriter<Event>,
) {
    let Ok(draws) = drawn.get(activate.entity) else {
        return;
    };
    let Ok(mut ui) = roots.get_mut(draws.root) else {
        return;
    };
    let element = ui.tree.element(draws.id);
    match element.kind {
        Kind::Link => {
            follow.write(FollowLink {
                target: element.target.clone(),
            });
        }
        // Pressing a select opens it.
        Kind::Select => {}
        Kind::Item => {
            let value = element.value.clone();
            let select = ui.tree.parent(draws.id).expect("an item is in a select");
            ui.tree.update(select, |e| e.value = value.clone());
            events.write(Event {
                root: draws.root,
                element: select,
                kind: EventKind::Change(value),
            });
        }
        _ => {
            events.write(Event {
                root: draws.root,
                element: draws.id,
                kind: EventKind::Activate,
            });
        }
    }
}

fn submit(
    input: On<FocusedInput<KeyboardInput>>,
    keys: Res<ButtonInput<KeyCode>>,
    roots: Query<&UiRoot>,
    mut inputs: Query<(&Draws, &mut EditableText)>,
    mut events: MessageWriter<Event>,
) {
    let key = &input.input;
    if key.state.is_pressed()
        && !key.repeat
        && key.key_code == KeyCode::Enter
        && let Ok((draws, mut typed)) = inputs.get_mut(input.focused_entity)
        // Enter then picks what an input method offers.
        && !typed.is_composing()
    {
        let wraps = (roots.get(draws.root)).is_ok_and(|ui| ui.tree.element(draws.id).lines > 1);
        if wraps && keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]) {
            typed.queue_edit(TextEdit::Insert("\n".into()));
            return;
        }
        events.write(Event {
            root: draws.root,
            element: draws.id,
            kind: EventKind::Submit(typed.value().to_string()),
        });
    }
}

fn toggle(
    change: On<ValueChange<bool>>,
    drawn: Query<&Draws>,
    mut roots: Query<&mut UiRoot>,
    mut events: MessageWriter<Event>,
) {
    let checked = change.value;
    record(change.source, &drawn, &mut roots, &mut events, |e| {
        e.checked = checked;
        Value::Bool(checked)
    });
}

fn slide(
    change: On<ValueChange<f32>>,
    drawn: Query<&Draws>,
    mut roots: Query<&mut UiRoot>,
    mut events: MessageWriter<Event>,
) {
    let value = change.value;
    record(change.source, &drawn, &mut roots, &mut events, |e| {
        let snapped = if e.step > 0.0 {
            e.min + ((value - e.min) / e.step).round() * e.step
        } else {
            value
        };
        e.value = Value::Number(snapped.clamp(e.min, e.max));
        e.value.clone()
    });
    if change.is_final {
        settle(change.source, &drawn, &roots, events);
    }
}

/// A click on a slider's line, without dragging, is never reported as final.
fn slider_released(
    released: On<Remove<Pressed>>,
    drawn: Query<&Draws>,
    roots: Query<&mut UiRoot>,
    events: MessageWriter<Event>,
) {
    settle(released.entity, &drawn, &roots, events);
}

fn settle(
    slider: Entity,
    drawn: &Query<&Draws>,
    roots: &Query<&mut UiRoot>,
    mut events: MessageWriter<Event>,
) {
    let Ok(draws) = drawn.get(slider) else {
        return;
    };
    let Ok(ui) = roots.get(draws.root) else {
        return;
    };
    if !ui.tree.contains(draws.id) || ui.tree.element(draws.id).kind != Kind::Slider {
        return;
    }
    events.write(Event {
        root: draws.root,
        element: draws.id,
        kind: EventKind::Settle(slider_value(ui.tree.element(draws.id))),
    });
}

/// Applies a control's change to its element and reports the new value.
fn record(
    source: Entity,
    drawn: &Query<&Draws>,
    roots: &mut Query<&mut UiRoot>,
    events: &mut MessageWriter<Event>,
    change: impl FnOnce(&mut Element) -> Value,
) {
    let Ok(draws) = drawn.get(source) else {
        return;
    };
    let Ok(mut ui) = roots.get_mut(draws.root) else {
        return;
    };
    let mut value = None;
    ui.tree.update(draws.id, |e| value = Some(change(e)));
    events.write(Event {
        root: draws.root,
        element: draws.id,
        kind: EventKind::Change(value.expect("update runs its change")),
    });
}

/// Opens and closes a select's list, as its button, items and list ask.
fn open_select(
    mut menu: On<MenuEvent>,
    drawn: Query<&Draws>,
    roots: Query<(&UiRoot, &Drawn)>,
    shown: Query<&Visibility>,
    mut focus: ResMut<InputFocus>,
    mut commands: Commands,
) {
    let select = menu.source;
    let Ok(draws) = drawn.get(select) else {
        return;
    };
    let Ok((ui, drawings)) = roots.get(draws.root) else {
        return;
    };
    if ui.tree.element(draws.id).kind != Kind::Select {
        return;
    }
    menu.propagate(false);
    let popup = drawings.0[&draws.id].parts[1];
    let open = shown.get(popup).is_ok_and(|v| *v == Visibility::Visible);
    let opening = |nav| (Visibility::Visible, MenuFocusState::Opening(nav));
    match menu.action {
        MenuAction::Open(nav) => {
            commands.entity(popup).insert(opening(nav));
        }
        MenuAction::Toggle if !open => {
            commands.entity(popup).insert(opening(NavAction::First));
        }
        MenuAction::Toggle | MenuAction::CloseAll => {
            commands.entity(popup).insert(Visibility::Hidden);
        }
        MenuAction::FocusRoot => focus.set(select, FocusCause::Navigated),
    }
}
