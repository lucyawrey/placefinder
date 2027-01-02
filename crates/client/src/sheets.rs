use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy_mod_xr::session::{XrState, session_running};
use ui::{Drawn, Event, EventKind, Length, Tree, UiRoot};

use crate::added_portals::OpenPortal;
use crate::bookmarks_screen::BookmarksScreenPlugin;
use crate::labels::PortalLabel;
use crate::menu::MenuOpen;
use crate::nav::{self, Nav, change, find};
use crate::places::{Status, Travel, Traveling};
use crate::portals::Portal;
use crate::settings::ChatExpanded;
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
            .init_resource::<ChatExpanded>()
            .add_plugins((SettingsScreenPlugin, BookmarksScreenPlugin))
            .add_systems(
                Update,
                (close.after(Traveling), show, hide_labels)
                    .chain()
                    .before(nav::act),
            );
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

/// How much of the window an expanded one takes, if that's more than `SIZE`.
const EXPANDED: f32 = 0.8;
/// The width of the expanded chat's list.
pub const EXPANDED_LIST: f32 = 280.0;
/// How wide the chat's conversation gets, so its lines stay easy to read.
pub const WIDEST_TALK: f32 = 880.0;
/// Both, with the space beside the conversation and the lines around them.
const WIDEST: f32 = EXPANDED_LIST + WIDEST_TALK + 35.0;

/// A sheet's size on a root this big. It never expands on the headset's panel.
pub fn size(root: &ComputedNode, on_panel: bool, expanded: bool) -> Vec2 {
    let space = root.size() * root.inverse_scale_factor();
    // It isn't laid out yet in the frame it opens.
    if space == Vec2::ZERO {
        return SIZE;
    }
    let most = (space * EXPANDED).round();
    let size = match expanded && !on_panel {
        true => SIZE.max(Vec2::new(most.x.min(WIDEST), most.y)),
        false => SIZE,
    };
    let above = if on_panel { BESIDE } else { HEIGHT };
    size.min(space - 2.0 * Vec2::new(BESIDE, above))
        .max(Vec2::ZERO)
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
    status: Res<Status>,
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
    let reloads = |to: &Travel| status.reloading.is_some() && to.reloads(&status);
    let went = travels.read().filter(|to| !reloads(to)).count() + opened.read().count() > 0;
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

pub fn show(
    mut sheets: Query<(
        &Sheet,
        &mut UiRoot,
        &mut Node,
        &ComputedNode,
        &mut BackgroundColor,
        Has<UiTargetCamera>,
    )>,
    open: Res<OpenSheet>,
    expanded: Res<ChatExpanded>,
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
        let color = if on_panel { Color::NONE } else { dim() };
        behind.set_if_neq(BackgroundColor(color));
        let size = size(computed, on_panel, *sheet == Sheet::Chat && expanded.0);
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
    mut labels: Query<&mut Visibility, With<PortalLabel>>,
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
