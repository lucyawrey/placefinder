use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};

use crate::frame::{edge, in_strip};
use crate::places::Status;
use crate::top_bar::Over;

/// In a Place whose manifest asks for it, clicking the scene captures the mouse for looking
/// around; pressing Escape releases it, so typing doesn't move the player.
pub struct MouseCapturePlugin;

impl Plugin for MouseCapturePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, grab_cursor);
    }
}

fn grab_cursor(
    status: Res<Status>,
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    mut focus: ResMut<InputFocus>,
    window: Single<(&Window, &mut CursorOptions), With<PrimaryWindow>>,
    over: Over,
    mut in_bar: Local<bool>,
) {
    let (window, mut cursor) = window.into_inner();
    let at = window.cursor_position();
    let pressed = mouse.just_pressed(MouseButton::Left);
    if pressed {
        *in_bar = at.is_some_and(|p| in_strip(window, &over, p));
    }
    // A press between the bar's pieces may be the start of moving the window, which the system
    // then takes over, so only its release is a click on the scene.
    let clicked = match *in_bar {
        true => mouse.just_released(MouseButton::Left),
        false => pressed,
    };
    let on_scene = at.is_some_and(|p| !over.piece(window, p) && edge(window, p).is_none());
    let allowed = status
        .current
        .as_ref()
        .is_some_and(|c| c.manifest.capture_mouse);
    let captured = cursor.grab_mode != CursorGrabMode::None;
    if captured && (keys.just_pressed(KeyCode::Escape) || !allowed) {
        cursor.grab_mode = CursorGrabMode::None;
        cursor.visible = true;
    } else if allowed && !captured && clicked && on_scene {
        focus.clear();
        cursor.grab_mode = CursorGrabMode::Locked;
        cursor.visible = false;
    }
}
