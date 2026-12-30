use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy_mod_xr::session::{XrState, session_running};
use ui::{Drawn, Event, EventKind, Length, Tree, UiRoot};

use crate::added_portals::OpenPortal;
use crate::bookmarks_screen::BookmarksScreenPlugin;
use crate::labels::WorldText;
use crate::menu::MenuOpen;
use crate::nav::{self, Nav, change, find};
use crate::places::Travel;
use crate::portals::Portal;
use crate::settings_screen::SettingsScreenPlugin;
use crate::suggestions::Suggestions;
use crate::theme::green_islands;
use crate::top_bar::{HEIGHT, Pieces};

/// The app's screens that show on a sheet over the dimmed Place.
pub struct SheetsPlugin;

impl Plugin for SheetsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<OpenSheet>()
            .init_resource::<MenuOpen>()
            .add_plugins((SettingsScreenPlugin, BookmarksScreenPlugin))
            .add_systems(Update, (close, show, hide_labels).chain().before(nav::act));
    }
}

/// On the root of each.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub enum Sheet {
    Settings,
    Bookmarks,
    Chat,
}

#[derive(Resource, Default)]
pub struct OpenSheet(pub Option<Sheet>);

impl OpenSheet {
    pub fn is(&self, sheet: Sheet) -> bool {
        self.0 == Some(sheet)
    }

    pub fn any(&self) -> bool {
        self.0.is_some()
    }

    pub fn toggle(&mut self, sheet: Sheet) {
        self.0 = (!self.is(sheet)).then_some(sheet);
    }
}

/// A sheet's size in a window with room for it, in logical pixels.
const SIZE: Vec2 = Vec2::new(880.0, 576.0);
/// The least space beside it.
const BESIDE: f32 = 16.0;

/// A sheet's size in a window, or one on a panel, with `above` kept free above and below it.
fn size_in(space: Vec2, above: f32) -> Vec2 {
    (SIZE.min(space - 2.0 * Vec2::new(BESIDE, above))).max(Vec2::ZERO)
}

/// The root of a sheet, whose file has the elements `sheet` and `done`.
pub fn root(name: &'static str, sheet: Sheet, tree: Tree) -> impl Bundle {
    let all = tree.root();
    (
        Name::new(name),
        Node {
            position_type: PositionType::Absolute,
            width: percent(100),
            height: percent(100),
            display: Display::None,
            ..default()
        },
        // Over the page, and under the bar.
        GlobalZIndex(1),
        UiRoot {
            tree,
            theme: green_islands(),
            assets: String::new(),
            tab_group: 0,
            see_through: true,
        },
        sheet,
        Pieces(vec![all]),
    )
}

/// Closes the open one with its button or Escape, or when the player goes somewhere.
pub fn close(
    mut events: MessageReader<Event>,
    mut travels: MessageReader<Travel>,
    mut opened: MessageReader<OpenPortal>,
    sheets: Query<&UiRoot, With<Sheet>>,
    navs: Query<(&Drawn, &Suggestions), With<Nav>>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut open: ResMut<OpenSheet>,
    mut focus: ResMut<InputFocus>,
) {
    let done = events.read().any(|e| {
        e.kind == EventKind::Activate
            && (sheets.get(e.root)).is_ok_and(|ui| ui.tree.element(e.element).id == "done")
    });
    let went = travels.read().count() + opened.read().count() > 0;
    if !open.any() {
        return;
    }
    let typing = (navs.iter()).any(|(drawn, list)| list.focused(drawn, &focus));
    let escaped = !typing && keys.just_pressed(KeyCode::Escape);
    if escaped {
        // It does nothing else this time.
        keys.clear_just_pressed(KeyCode::Escape);
    }
    if done || went || escaped {
        open.0 = None;
        focus.clear();
    }
}

fn show(
    mut sheets: Query<(
        &Sheet,
        &mut UiRoot,
        &mut Node,
        &ComputedNode,
        &mut BackgroundColor,
        Has<UiTargetCamera>,
    )>,
    open: Res<OpenSheet>,
) {
    for (sheet, mut ui, mut node, computed, mut behind, on_panel) in &mut sheets {
        let shown = open.is(*sheet);
        let display = if shown { Display::Flex } else { Display::None };
        if node.display != display {
            node.display = display;
        }
        if !shown {
            continue;
        }
        // Nothing is behind it on the headset's panel, which has no bar either.
        let (color, bar) = match on_panel {
            true => (Color::NONE, BESIDE),
            false => (dim(), HEIGHT),
        };
        behind.set_if_neq(BackgroundColor(color));
        let space = computed.size() * computed.inverse_scale_factor();
        // It isn't laid out yet in the frame it opens.
        let size = match space {
            Vec2::ZERO => SIZE,
            space => size_in(space, bar),
        };
        let sheet = find(&ui.tree, "sheet");
        change(&mut ui.tree, sheet, |e| {
            e.width = Some(Length::Px(size.x));
            e.height = Some(Length::Px(size.y));
        });
    }
}

/// What covers the Place under a screen.
pub fn dim() -> Color {
    Color::srgba_u8(21, 23, 20, 227)
}

/// Portal labels are too bright to leave over the dimmed Place. A headset's view never dims.
fn hide_labels(
    open: Res<OpenSheet>,
    menu: Res<MenuOpen>,
    headset: Option<Res<XrState>>,
    portals: Query<&Children, With<Portal>>,
    mut labels: Query<&mut Visibility, With<WorldText>>,
) {
    let dimmed = (open.any() || menu.0) && !session_running(headset);
    for &child in portals.iter().flatten() {
        if let Ok(mut label) = labels.get_mut(child) {
            label.set_if_neq(match dimmed {
                true => Visibility::Hidden,
                false => Visibility::Inherited,
            });
        }
    }
}
