use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::ui::UiGlobalTransform;
use bevy::window::PrimaryWindow;
use bevy_mod_xr::session::XrState;
use place::Text;
use ui::{Drawn, Element, IconName, Id, Kind, Tree, UiRoot};

use crate::frame::edge;
use crate::mouse_capture::ChatOpen;
use crate::nav::{Nav, NavPlugin, change, find, read, set_tooltips};
use crate::player::{Mode, Player};
use crate::recents::Shelves;
use crate::restart::in_vr;
use crate::settings::EnterOpens;
use crate::sheets::{OpenSheet, Sheet};
use crate::theme::{ThemeFonts, green_islands};
use crate::vr_ui::PanelMenu;
use crate::window_mode::{Buttons, IsImmersive, WindowModePlugin, show_on};

/// The floating bar over the Place, drawn by the UI system from `top_bar.cml`.
pub struct TopBarPlugin;

impl Plugin for TopBarPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins((NavPlugin, WindowModePlugin))
            .init_resource::<ThemeFonts>()
            .init_resource::<OpenSheet>()
            .init_resource::<ChatOpen>()
            .add_systems(Startup, spawn)
            .add_systems(
                Update,
                (show, lower_words, make_room)
                    .chain()
                    .after(crate::window_mode::act),
            );
    }
}

/// How much of the window's top the bar takes, in logical pixels.
pub const HEIGHT: f32 = 68.0;
/// Where its pieces end, from the window's top, in logical pixels. Above this it acts as one solid
/// bar, though the Place shows between its pieces.
pub const BOTTOM: f32 = 56.0;

/// The least space around a floating piece, in logical pixels.
pub const AROUND: f32 = 12.0;

/// The agent chat's width, in logical pixels.
pub fn chat_width(window: &Window) -> f32 {
    (window.width() - 2.0 * AROUND).clamp(0.0, 380.0)
}

/// The pieces of a root that float over the Place, which clicks on don't reach. Every root of the
/// app's own has it, and Places' pages don't.
#[derive(Component)]
pub struct Pieces(pub Vec<Id>);

#[derive(Component)]
pub struct TopBar;

/// The address's piece, in logical pixels, the most that the pieces beside it take, and what the
/// flying badge or one more button adds to that.
pub const ADDRESS_WIDTH: f32 = 560.0;
const BESIDE_ADDRESS: f32 = 436.0;
const BADGE: f32 = 90.0;
const BUTTON: f32 = 32.0;
/// A Place's card under the address, in logical pixels.
const CARD: f32 = 104.0;
/// How much narrower the shelves are than the address they drop down from, in logical pixels.
const AROUND_SHELVES: f32 = 14.0;

fn spawn(mut commands: Commands) {
    let mut tree = read("top_bar.cml", include_str!("top_bar.cml"));
    let nav = Nav::add(&mut tree, "recent_cards", CARD, true, true, 50);
    let buttons = Buttons::add(&mut tree);
    set_tooltips(
        &mut tree,
        &[
            ("chat", Text::chat),
            ("portals", Text::portals_or_go),
            ("settings", Text::settings),
            ("mode", Text::immersive_mode),
            ("leave_vr", Text::restart_on_desktop),
        ],
    );
    for id in ["chat", "chat_dot"] {
        let id = find(&tree, id);
        tree.update(id, |e| e.hidden = !cfg!(feature = "agent-chat"));
    }
    let pieces = [
        "left",
        "middle",
        "right",
        "suggestions",
        "recents",
        "failed",
        "choices",
    ];
    let pieces = Pieces(pieces.map(|id| find(&tree, id)).into());
    commands.spawn((
        Name::new("Top bar"),
        Node {
            width: percent(100),
            ..default()
        },
        // Over the sheets.
        GlobalZIndex(2),
        // Clicks between its pieces reach the Place.
        Pickable::IGNORE,
        UiRoot {
            tree,
            theme: green_islands(),
            assets: String::new(),
            // Before the page's group, which is 0, so Tab cycles through the bar and then the page.
            tab_group: -1,
            see_through: true,
        },
        TopBar,
        buttons,
        nav,
        pieces,
    ));
}

fn show(
    bar: Single<(&mut UiRoot, &mut Node, &mut Shelves), With<TopBar>>,
    immersive: IsImmersive,
    headset: Option<Res<XrState>>,
    player: Option<Single<&Player>>,
    sheet: Res<OpenSheet>,
    enter: Res<EnterOpens>,
    window: Single<&Window, With<PrimaryWindow>>,
) {
    let (mut ui, mut node, mut shelves) = bar.into_inner();
    let display = match immersive.on() {
        true => Display::None,
        false => Display::Flex,
    };
    if node.display != display {
        node.display = display;
    }
    let mode = player.map_or(Mode::Walking, |p| p.mode());
    let tree = &mut ui.tree;
    let mut set = |id: &str, to: &dyn Fn(&mut Element)| {
        let id = find(tree, id);
        change(tree, id, to);
    };
    let badge = if mode == Mode::Walking { 0.0 } else { BADGE };
    let in_vr = in_vr(headset);
    // Both the ways out of VR and into immersive mode show while the headset isn't in use.
    let button = if in_vr && !immersive.in_headset() {
        BUTTON
    } else {
        0.0
    };
    let chat = if cfg!(feature = "agent-chat") {
        BUTTON
    } else {
        0.0
    };
    let width = (window.width() - BESIDE_ADDRESS - badge - button - chat).clamp(0.0, ADDRESS_WIDTH);
    set("middle", &|e| e.width = Some(ui::Length::Px(width)));
    shelves.room = width - AROUND_SHELVES;
    let noclip = mode == Mode::Noclip;
    set("flying_room", &|e| e.hidden = mode == Mode::Walking);
    set("settings_room", &|e| e.hidden = mode != Mode::Walking);
    set("flying", &|e| {
        let text = match noclip {
            true => Text::stop_noclip,
            false => Text::stop_flying,
        };
        e.tooltip = text.get().into();
    });
    set("flying_icon", &|e| {
        e.icon = Some(match noclip {
            true => IconName::Ghost,
            false => IconName::Navigation,
        })
    });
    set("flying_text", &|e| {
        e.text = if noclip { "Noclip" } else { "Flying" }.into();
    });
    // The window is always in browser mode in VR.
    set("mode", &|e| e.hidden = immersive.in_headset());
    set("leave_vr", &|e| e.hidden = !in_vr);
    show_on(tree, "settings", sheet.is(Sheet::Settings));
    show_on(tree, "portals", enter.0);
}

/// Moves text and icons down by the screen pixels that rounding leaves them too high by, which shows
/// in short pieces like the bar's. Bevy rounds a line's baseline up to a whole pixel, and layout rounds
/// again when the bar's edge falls between pixels.
fn lower_words(
    mut roots: Query<&mut UiRoot, (Or<(With<Nav>, With<Buttons>)>, Without<PanelMenu>)>,
    window: Single<&Window, With<PrimaryWindow>>,
    mut lowered_for: Local<f32>,
) {
    let scale = window.scale_factor();
    if *lowered_for == scale {
        return;
    }
    *lowered_for = scale;
    for mut ui in &mut roots {
        lower(&mut ui.tree, scale);
    }
}

/// The same for one tree, drawn at `scale`.
pub fn lower(tree: &mut Tree, scale: f32) {
    let layout = if (BOTTOM * scale).fract() == 0.0 {
        0.0
    } else {
        1.0
    };
    let mut ids = vec![tree.root()];
    while let Some(id) = ids.pop() {
        ids.extend(tree.children(id));
        let baseline = match tree.element(id).kind {
            Kind::Text | Kind::TextInput => 1.0,
            // An icon's line is as tall as its size.
            Kind::Icon => 0.0,
            _ => continue,
        };
        let top = Some(ui::Length::Px((baseline + layout) / scale));
        change(tree, id, |e| e.top = top);
    }
}

/// Starts each Place's page below the bar and beside the agent chat, with the page's background
/// behind them. The headset's panel has neither.
fn make_room(
    mut pages: Query<&mut Node, (With<UiRoot>, Without<Pieces>)>,
    immersive: IsImmersive,
    chat: Res<ChatOpen>,
    window: Single<&Window, With<PrimaryWindow>>,
) {
    let top = px(if immersive.in_headset() { 0.0 } else { HEIGHT });
    let right = px(match chat.0 && !immersive.in_headset() {
        true => chat_width(&window) + 2.0 * AROUND,
        false => 0.0,
    });
    for mut page in &mut pages {
        if (page.padding.top, page.padding.right) != (top, right) {
            (page.padding.top, page.padding.right) = (top, right);
        }
    }
}

/// Tells whether a point is on one of the UI's floating pieces.
#[derive(SystemParam)]
pub struct Over<'w, 's> {
    // One with a camera of its own is on the headset's panel.
    roots:
        Query<'w, 's, (&'static UiRoot, &'static Drawn, &'static Pieces), Without<UiTargetCamera>>,
    nodes: Query<'w, 's, (&'static ComputedNode, &'static UiGlobalTransform)>,
}

impl Over<'_, '_> {
    /// Whether the point is on none of the pieces, nor where dragging moves or resizes the window.
    pub fn scene(&self, window: &Window, point: Vec2) -> bool {
        point.y >= BOTTOM && !self.piece(window, point) && edge(window, point).is_none()
    }

    /// `point` is in the window's logical pixels.
    pub fn piece(&self, window: &Window, point: Vec2) -> bool {
        let point = point * window.scale_factor();
        self.roots
            .iter()
            .any(|(_, drawn, pieces)| pieces.0.iter().any(|&id| self.on(drawn, id, point)))
    }

    /// Whether the point is on something in the pieces that takes presses, disabled or not.
    pub fn control(&self, window: &Window, point: Vec2) -> bool {
        let point = point * window.scale_factor();
        self.roots.iter().any(|(ui, drawn, pieces)| {
            let mut ids = pieces.0.clone();
            while let Some(id) = ids.pop() {
                let element = ui.tree.element(id);
                if (element.pressable() || element.focusable()) && self.on(drawn, id, point) {
                    return true;
                }
                ids.extend(ui.tree.children(id));
            }
            false
        })
    }

    /// `point` is in the window's physical pixels.
    fn on(&self, drawn: &Drawn, id: Id, point: Vec2) -> bool {
        drawn
            .entity(id)
            .and_then(|e| self.nodes.get(e).ok())
            .is_some_and(|(node, transform)| node.contains_point(*transform, point))
    }
}
