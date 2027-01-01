use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};
use place::Text;
use ui::{Element, UiRoot};

use crate::menu::MenuOpen;
use crate::nav::{change, find, read};
use crate::panels::Panel;
use crate::places::{Arrived, Status};
use crate::settings::Immersive;
use crate::sheets::{OpenSheet, Sheet};
use crate::theme::green_islands;
use crate::top_bar::Pieces;
use crate::window_mode::{self, IsImmersive};

/// Short help messages at the bottom of the window, one at a time, that take no clicks.
pub struct ToastsPlugin;

impl Plugin for ToastsPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<Toast>()
            .init_resource::<OpenSheet>()
            .add_systems(Startup, spawn)
            .add_systems(
                Update,
                (remind, warn, show, let_clicks_through)
                    .chain()
                    .after(window_mode::act),
            );
    }
}

/// Shows it, in place of any other.
#[derive(Message, Clone, Copy, Debug, PartialEq)]
pub enum Toast {
    OpenMenu,
    /// Opening the headset's menu, with the button it names.
    OpenPanel(&'static str),
    MovementLocked,
    #[cfg_attr(not(feature = "agent-chat"), expect(dead_code))]
    AgentDone,
    #[cfg_attr(not(feature = "agent-chat"), expect(dead_code))]
    AgentAsks,
    TeleportingLocked,
    ReloadFailed,
    /// A Portal the player can't see opened in a Doorway.
    InDoorway,
}

impl Toast {
    fn text(self) -> Text {
        match self {
            Toast::OpenMenu | Toast::OpenPanel(_) => Text::menu_hint,
            Toast::MovementLocked => Text::flying_locked,
            Toast::AgentDone => Text::agent_done,
            Toast::AgentAsks => Text::agent_asks,
            Toast::TeleportingLocked => Text::teleporting_locked,
            Toast::ReloadFailed => Text::reload_failed,
            Toast::InDoorway => Text::opened_in_doorway,
        }
    }

    /// The key or button it says to press.
    fn key(self) -> Option<&'static str> {
        match self {
            Toast::OpenMenu => Some("Esc"),
            Toast::OpenPanel(button) => Some(button),
            Toast::MovementLocked
            | Toast::TeleportingLocked
            | Toast::ReloadFailed
            | Toast::InDoorway
            | Toast::AgentDone
            | Toast::AgentAsks => None,
        }
    }
}

/// How long one shows, in seconds.
const SHOWN: f32 = 5.0;

/// On the root they show in, which is in the headset while it's in use, and in the window
/// otherwise.
#[derive(Component)]
pub struct Toasts;

impl Toasts {
    pub fn node() -> Node {
        Node {
            position_type: PositionType::Absolute,
            width: percent(100),
            height: percent(100),
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::End,
            padding: UiRect::bottom(px(32)),
            ..default()
        }
    }
}

fn spawn(mut commands: Commands) {
    commands.spawn((
        Name::new("Toasts"),
        Toasts::node(),
        // Over the menu and settings.
        GlobalZIndex(2),
        Pickable::IGNORE,
        UiRoot {
            tree: read("toasts.cml", include_str!("toasts.cml")),
            theme: green_islands(),
            assets: String::new(),
            tab_group: -1,
            see_through: true,
        },
        Toasts,
        Pieces(Vec::new()),
    ));
}

/// Says that Escape opens the menu, once the player looks around in a Place they just arrived in,
/// or in the mode they just turned on, until they've pressed it once.
fn remind(
    immersive: IsImmersive,
    mode: Res<Immersive>,
    keys: Res<ButtonInput<KeyCode>>,
    cursor: Single<&CursorOptions, With<PrimaryWindow>>,
    mut arrived: MessageReader<Arrived>,
    mut due: Local<bool>,
    mut known: Local<bool>,
    mut toasts: MessageWriter<Toast>,
) {
    *known |= immersive.on() && keys.just_pressed(KeyCode::Escape);
    *due |= arrived.read().count() > 0 || mode.is_changed();
    if *due && immersive.on() && cursor.grab_mode != CursorGrabMode::None {
        *due = false;
        if !*known {
            toasts.write(Toast::OpenMenu);
        }
    }
}

/// Says that the current Place failed to load again, where the top bar doesn't show it.
fn warn(
    immersive: IsImmersive,
    status: Res<Status>,
    mut reloading: Local<bool>,
    mut toasts: MessageWriter<Toast>,
) {
    let was = std::mem::replace(&mut *reloading, status.reloading.is_some());
    if was && !*reloading && status.failed.is_some() && immersive.on() {
        toasts.write(Toast::ReloadFailed);
    }
}

pub fn show(
    mut root: Single<&mut UiRoot, With<Toasts>>,
    immersive: IsImmersive,
    menu: Res<MenuOpen>,
    sheet: Res<OpenSheet>,
    panel: Option<Res<Panel>>,
    time: Res<Time<Real>>,
    mut asked: MessageReader<Toast>,
    mut showing: Local<Option<(Toast, f32)>>,
) {
    if let Some((toast, left)) = &mut *showing {
        *left -= time.delta_secs();
        let done = match toast {
            Toast::OpenMenu => menu.0 || !immersive.on(),
            Toast::OpenPanel(_) => {
                !immersive.in_headset() || panel.is_some_and(|panel| panel.shows_menu())
            }
            Toast::MovementLocked
            | Toast::TeleportingLocked
            | Toast::ReloadFailed
            | Toast::InDoorway => false,
            Toast::AgentDone | Toast::AgentAsks => sheet.is(Sheet::Chat),
        };
        if done || *left <= 0.0 {
            *showing = None;
        }
    }
    if let Some(toast) = asked.read().last() {
        *showing = Some((*toast, SHOWN));
    }
    let tree = &mut root.tree;
    let mut set = |id: &str, to: &dyn Fn(&mut Element)| {
        let id = find(tree, id);
        change(tree, id, to);
    };
    set("toast", &|e| e.hidden = showing.is_none());
    if let Some((toast, _)) = *showing {
        set("toast_text", &|e| e.text = toast.text().get().into());
        set("key", &|e| e.hidden = toast.key().is_none());
        set("key_shown", &|e| {
            e.text = toast.key().unwrap_or_default().into();
        });
        set("no_key", &|e| e.hidden = toast.key().is_some());
    }
}

fn let_clicks_through(
    root: Single<Entity, With<Toasts>>,
    children: Query<&Children>,
    nodes: Query<Option<&Pickable>, With<Node>>,
    mut commands: Commands,
) {
    for node in children.iter_descendants(*root) {
        if (nodes.get(node)).is_ok_and(|p| p != Some(&Pickable::IGNORE)) {
            commands.entity(node).insert(Pickable::IGNORE);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bevy::time::TimeUpdateStrategy;

    use place::Lock;

    use super::*;
    use crate::menu::tests::{escape, exploring};
    use crate::places::Status;
    use crate::places::tests::tap;

    /// The text of the toast that shows.
    fn shown(app: &mut App) -> Option<String> {
        app.update();
        let mut roots = app.world_mut().query_filtered::<&UiRoot, With<Toasts>>();
        let tree = &roots.single(app.world()).unwrap().tree;
        let text = tree.element(find(tree, "toast_text")).text.clone();
        (!tree.element(find(tree, "toast")).hidden).then_some(text)
    }

    #[test]
    fn the_menus_hint_never_shows_again_once_escape_was_pressed() {
        let mut app = exploring(true);
        assert_eq!(shown(&mut app).as_deref(), Some(Text::menu_hint.get()));
        escape(&mut app);
        assert_eq!(shown(&mut app), None);
        escape(&mut app);
        app.world_mut().resource_mut::<Immersive>().set_changed();
        assert_eq!(shown(&mut app), None);
    }

    #[test]
    fn flying_in_a_locked_place_says_why_not_for_a_moment() {
        let mut app = exploring(false);
        tap(&mut app, KeyCode::KeyF);
        assert_eq!(shown(&mut app), None);
        let mut status = app.world_mut().resource_mut::<Status>();
        let current = status.current.as_mut().unwrap();
        current.manifest.movement.lock = Lock::Locked;
        tap(&mut app, KeyCode::KeyV);
        assert_eq!(shown(&mut app).as_deref(), Some(Text::flying_locked.get()));
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs(6)));
        app.update();
        assert_eq!(shown(&mut app), None);
    }
}
