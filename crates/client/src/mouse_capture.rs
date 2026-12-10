use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};

use crate::address_bar::AddressBar;
use crate::places::Status;

/// In a Place whose manifest asks for it, clicking the scene captures the mouse for looking
/// around; clicking the address bar or pressing Escape releases it, so typing doesn't move the
/// player.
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
    bar: Single<&ComputedNode, With<AddressBar>>,
) {
    let (window, mut cursor) = window.into_inner();
    let in_bar = window
        .cursor_position()
        .is_some_and(|p| p.y < AddressBar::height(&bar));
    let clicked_bar = mouse.just_pressed(MouseButton::Left) && in_bar;
    let allowed = status
        .current
        .as_ref()
        .is_some_and(|c| c.manifest.capture_mouse);
    let disallowed = !allowed && cursor.grab_mode != CursorGrabMode::None;
    if keys.just_pressed(KeyCode::Escape) || clicked_bar || disallowed {
        cursor.grab_mode = CursorGrabMode::None;
        cursor.visible = true;
    } else if allowed
        && mouse.just_pressed(MouseButton::Left)
        && cursor.grab_mode == CursorGrabMode::None
    {
        focus.clear();
        cursor.grab_mode = CursorGrabMode::Locked;
        cursor.visible = false;
    }
}
