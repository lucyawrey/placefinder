use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::text::EditableText;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};
use bevy_mod_xr::session::{XrState, session_running};

use crate::menu::MenuOpen;
use crate::places::Status;
use crate::sheets::OpenSheet;
use crate::top_bar::Over;

/// In a Place whose manifest asks for it, clicking the scene captures the mouse for looking
/// around. Pressing Escape or leaving the window releases it, so typing doesn't move the player.
pub struct MouseCapturePlugin;

impl Plugin for MouseCapturePlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<Capture>()
            .init_resource::<MenuOpen>()
            .init_resource::<ChatOpen>()
            .add_systems(Update, grab_cursor);
    }
}

/// Whether the agent chat shows, which leaves the mouse free until a click on the Place. It never
/// does in a build without the chat.
#[derive(Resource, Default)]
pub struct ChatOpen(pub bool);

/// Asks to capture the mouse in a Place that allows it, as a click would.
#[derive(Message)]
pub struct Capture;

pub fn grab_cursor(
    status: Res<Status>,
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    mut focus: ResMut<InputFocus>,
    window: Single<(&Window, &mut CursorOptions), With<PrimaryWindow>>,
    over: Over,
    sheet: Res<OpenSheet>,
    menu: Res<MenuOpen>,
    inputs: Query<(), With<EditableText>>,
    headset: Option<Res<XrState>>,
    mut asked: MessageReader<Capture>,
) {
    let (window, mut cursor) = window.into_inner();
    let at = window.cursor_position();
    let clicked = mouse.just_pressed(MouseButton::Left);
    let on_scene = at.is_some_and(|p| over.scene(window, p));
    let allowed = status.captures_mouse() && !session_running(headset);
    let captured = cursor.grab_mode != CursorGrabMode::None;
    let asked = asked.read().count() > 0;
    let typing = focus.get().is_some_and(|f| inputs.contains(f));
    let away = !window.focused || sheet.any() || menu.0;
    if captured && (keys.just_pressed(KeyCode::Escape) || !allowed || away || typing) {
        cursor.grab_mode = CursorGrabMode::None;
        cursor.visible = true;
    } else if allowed && !captured && ((clicked && on_scene) || (asked && !away)) {
        focus.clear();
        cursor.grab_mode = CursorGrabMode::Locked;
        cursor.visible = false;
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;
    use bevy::input::ButtonState;
    use bevy::input::mouse::MouseButtonInput;

    use super::*;
    use crate::frame::FramePlugin;
    use crate::history::HistoryPlugin;
    use crate::places::tests::{add_walking, app_with, example, travel};
    use crate::top_bar::TopBarPlugin;

    fn app() -> App {
        let mut app = app_with(|app| {
            add_walking(app);
            app.add_plugins((HistoryPlugin, TopBarPlugin, FramePlugin, MouseCapturePlugin));
        });
        travel(&mut app, &example(""));
        // The bar shows the Place's name a frame later, and is laid out with it after that.
        (0..3).for_each(|_| app.update());
        app
    }

    /// Between the bar's pieces, and on the Place's name in the middle one.
    const BARE: [Vec2; 2] = [Vec2::new(250.0, 34.0), Vec2::new(395.0, 34.0)];

    fn point(app: &mut App, at: Vec2) -> Entity {
        let world = app.world_mut();
        let mut windows = world.query_filtered::<(Entity, &mut Window), With<PrimaryWindow>>();
        let (entity, mut window) = windows.single_mut(world).unwrap();
        window.set_cursor_position(Some(at));
        entity
    }

    fn click(app: &mut App, window: Entity, state: ButtonState) {
        app.world_mut().write_message(MouseButtonInput {
            button: MouseButton::Left,
            state,
            window,
        });
        app.update();
    }

    #[test]
    fn every_drag_moves_the_window_though_the_system_keeps_the_releases() {
        let mut app = app();
        for drag in 1..=3 {
            let window = point(&mut app, BARE[0]);
            click(&mut app, window, ButtonState::Pressed);
            point(&mut app, BARE[0] + Vec2::X * 10.0);
            app.update();
            let mut shown = app.world_mut().get_mut::<Window>(window).unwrap();
            assert!(shown.internal.take_move_request(), "drag {drag}");
            app.update();
        }
    }

    #[test]
    fn a_click_captures_the_mouse_only_below_the_bar() {
        let mut app = app();
        let [between, name] = BARE;
        for (at, captures) in [
            (between, false),
            (name, false),
            (Vec2::new(250.0, 60.0), true),
        ] {
            let window = point(&mut app, at);
            for state in [ButtonState::Pressed, ButtonState::Released] {
                click(&mut app, window, state);
            }
            let cursor = app.world().get::<CursorOptions>(window).unwrap();
            assert_eq!(cursor.grab_mode != CursorGrabMode::None, captures, "{at}");
        }
    }

    #[test]
    fn only_the_bars_controls_dont_move_the_window() {
        let mut app = app();
        let home = Vec2::new(106.0, 34.0);
        let address = Vec2::new(700.0, 34.0);
        let [between, name] = BARE;
        let on_control = move |window: Single<&Window, With<PrimaryWindow>>, over: Over| {
            [between, name, home, address].map(|at| over.control(&window, at))
        };
        assert_eq!(
            app.world_mut().run_system_once(on_control).unwrap(),
            [false, false, true, true]
        );
    }
}
