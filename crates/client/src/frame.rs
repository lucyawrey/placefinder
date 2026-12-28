use bevy::ecs::system::{NonSendMarker, SystemParam};
use bevy::input::ButtonState;
use bevy::input::mouse::MouseButtonInput;
use bevy::math::CompassOctant;
use bevy::prelude::*;
use bevy::window::{
    CursorGrabMode, CursorIcon, CursorOptions, PresentMode, PrimaryWindow, SystemCursorIcon,
    WindowEvent, WindowMode, WindowResized,
};
use bevy::winit::WINIT_WINDOWS;

use crate::top_bar::{BOTTOM, Over};
use crate::window_mode::is_fullscreen;

/// The window without the system's title bar: moving, resizing and maximizing it by its own bar
/// and edges. macOS keeps its window buttons, moved into the bar, and its own resizing.
pub struct FramePlugin;

impl Plugin for FramePlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<Maximize>()
            .add_message::<Fullscreen>()
            .init_resource::<Lights>()
            .add_systems(
                Update,
                (resize, drag, maximize, fullscreen, keep_up).chain(),
            );
        #[cfg(target_os = "macos")]
        app.add_systems(Update, lights::place);
    }
}

/// Fills the screen with the window, or puts it back if it does.
#[derive(Message)]
pub struct Maximize;

/// Fills the screen with the window and hides the system's own bars, or puts it back if it does.
#[derive(Message)]
pub struct Fullscreen;

/// Whether macOS's window buttons are in the bar, as they are outside fullscreen.
#[derive(Resource, Default, PartialEq)]
pub struct Lights(pub bool);

/// The window's looks. In VR on Windows and Linux it keeps the system's title bar, since the top
/// bar is on the headset's panel.
pub fn window(vr: bool) -> Window {
    Window {
        decorations: cfg!(target_os = "macos") || vr,
        titlebar_transparent: true,
        titlebar_show_title: false,
        fullsize_content_view: true,
        ..default()
    }
}

/// How far the mouse moves before a press on the bar moves the window, in logical pixels.
const DRAG: f32 = 4.0;
/// The longest time between the presses of a double click, in seconds.
const DOUBLE: f32 = 0.4;
/// How far from the window's edge a press resizes it, in logical pixels.
const EDGE: f32 = 6.0;
/// How long after the window last changed size it counts as done being resized, in seconds.
const SETTLED: f32 = 0.3;

/// Lets go of the mouse button when the system takes over a drag, since the system keeps the real
/// release to itself and the next press would look like the same one.
#[derive(SystemParam)]
struct LetGo<'w> {
    buttons: MessageWriter<'w, MouseButtonInput>,
    // Picking reads these instead.
    events: MessageWriter<'w, WindowEvent>,
}

impl LetGo<'_> {
    fn left(&mut self, window: Entity) {
        let released = MouseButtonInput {
            button: MouseButton::Left,
            state: ButtonState::Released,
            window,
        };
        self.buttons.write(released);
        self.events.write(released.into());
    }
}

/// The bar moves the window when dragged by anything but a control, and maximizes it when double
/// clicked there.
fn drag(
    mouse: Res<ButtonInput<MouseButton>>,
    time: Res<Time>,
    window: Single<(Entity, &mut Window, &CursorOptions), With<PrimaryWindow>>,
    over: Over,
    mut from: Local<Option<Vec2>>,
    mut pressed: Local<Option<f32>>,
    mut maximize: MessageWriter<Maximize>,
    mut let_go: LetGo,
) {
    let (entity, mut window, cursor) = window.into_inner();
    let at = window.cursor_position();
    if mouse.just_pressed(MouseButton::Left) {
        let free = cursor.grab_mode == CursorGrabMode::None && !is_fullscreen(&window);
        *from = at.filter(|&p| {
            free && p.y < BOTTOM && edge(&window, p).is_none() && !over.control(&window, p)
        });
        let now = time.elapsed_secs();
        let twice = pressed.is_some_and(|last| now - last < DOUBLE);
        *pressed = from.is_some().then_some(now);
        if twice && from.is_some() {
            (*from, *pressed) = (None, None);
            maximize.write(Maximize);
        }
    } else if !mouse.pressed(MouseButton::Left) {
        *from = None;
    }
    if let (Some(start), Some(at)) = (*from, at)
        && start.distance(at) > DRAG
    {
        (*from, *pressed) = (None, None);
        window.start_drag_move();
        let_go.left(entity);
    }
}

/// The edge or corner a press at `point` resizes the window by. Windows with a system frame have
/// their own.
pub fn edge(window: &Window, point: Vec2) -> Option<CompassOctant> {
    use CompassOctant::*;
    if window.decorations || is_fullscreen(window) {
        return None;
    }
    let near = |near: bool, far: bool| i32::from(far) - i32::from(near);
    let x = near(point.x < EDGE, point.x > window.width() - EDGE);
    let y = near(point.y < EDGE, point.y > window.height() - EDGE);
    Some(match (x, y) {
        (0, -1) => North,
        (1, -1) => NorthEast,
        (1, 0) => East,
        (1, 1) => SouthEast,
        (0, 1) => South,
        (-1, 1) => SouthWest,
        (-1, 0) => West,
        (-1, -1) => NorthWest,
        _ => return None,
    })
}

fn resize(
    mouse: Res<ButtonInput<MouseButton>>,
    window: Single<(Entity, &mut Window, &CursorOptions), With<PrimaryWindow>>,
    mut shown: Local<Option<CompassOctant>>,
    mut commands: Commands,
    mut let_go: LetGo,
) {
    use CompassOctant::*;
    let (entity, mut window, cursor) = window.into_inner();
    let free = cursor.grab_mode == CursorGrabMode::None;
    let at = window.cursor_position().filter(|_| free);
    let edge = at.and_then(|at| edge(&window, at));
    if *shown != edge {
        *shown = edge;
        let icon = match edge {
            None => SystemCursorIcon::Default,
            Some(North | South) => SystemCursorIcon::NsResize,
            Some(East | West) => SystemCursorIcon::EwResize,
            Some(NorthEast | SouthWest) => SystemCursorIcon::NeswResize,
            Some(NorthWest | SouthEast) => SystemCursorIcon::NwseResize,
        };
        commands.entity(entity).insert(CursorIcon::from(icon));
    }
    if let Some(edge) = edge.filter(|_| mouse.just_pressed(MouseButton::Left)) {
        window.start_drag_resize(edge);
        let_go.left(entity);
    }
}

/// Shows only the newest frame while the window is being resized. With vsync, frames drawn at sizes
/// it has already left queue up, and can stall it for a fifth of a second.
fn keep_up(
    mut resized: MessageReader<WindowResized>,
    time: Res<Time<Real>>,
    mut window: Single<&mut Window, With<PrimaryWindow>>,
    mut resizing: Local<Option<(PresentMode, f32)>>,
) {
    let now = time.elapsed_secs();
    if resized.read().count() > 0 {
        let (_, last) = resizing.get_or_insert((window.present_mode, now));
        *last = now;
        window.present_mode = PresentMode::Mailbox;
    } else if let Some((usual, _)) = resizing.take_if(|(_, last)| now - *last > SETTLED) {
        window.present_mode = usual;
    }
}

fn maximize(
    mut asked: MessageReader<Maximize>,
    window: Single<(Entity, &mut Window), With<PrimaryWindow>>,
    _main_thread: NonSendMarker,
) {
    if asked.read().count() == 0 {
        return;
    }
    let (entity, mut window) = window.into_inner();
    if is_fullscreen(&window) {
        window.mode = WindowMode::Windowed;
        return;
    }
    let maximized = WINIT_WINDOWS
        .with_borrow(|windows| windows.get_window(entity).is_some_and(|w| w.is_maximized()));
    window.set_maximized(!maximized);
}

fn fullscreen(
    mut asked: MessageReader<Fullscreen>,
    mut window: Single<&mut Window, With<PrimaryWindow>>,
) {
    if asked.read().count() > 0 {
        window.mode = match is_fullscreen(&window) {
            true => WindowMode::Windowed,
            false => WindowMode::BorderlessFullscreen(MonitorSelection::Current),
        };
    }
}

#[cfg(target_os = "macos")]
mod lights {
    use bevy::ecs::system::NonSendMarker;
    use bevy::prelude::*;
    use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};
    use objc2_app_kit::{NSApplication, NSView, NSWindow, NSWindowButton, NSWindowStyleMask};
    use objc2_foundation::{MainThreadMarker, NSPoint, NSRect, NSSize};

    use super::Lights;
    use crate::top_bar::HEIGHT;
    use crate::window_mode::IsImmersive;

    /// Where the first button starts, and from one to the next, in points.
    const LEFT: f64 = 24.0;
    const APART: f64 = 20.0;

    /// Keeps the window buttons level with the bar. macOS puts them back when the window is
    /// resized or leaves fullscreen, so this checks every frame. In immersive mode they hide with
    /// the rest of the app's UI while the mouse is captured.
    pub fn place(
        mut lights: ResMut<Lights>,
        immersive: IsImmersive,
        cursor: Single<&CursorOptions, With<PrimaryWindow>>,
        _main_thread: NonSendMarker,
    ) {
        let hidden = immersive.on() && cursor.grab_mode != CursorGrabMode::None;
        let Some(main) = MainThreadMarker::new() else {
            return;
        };
        for window in &NSApplication::sharedApplication(main).windows() {
            if let Some(shown) = place_in(window, hidden) {
                lights.set_if_neq(Lights(shown));
            }
        }
    }

    /// Whether the buttons are in the bar, or `None` for a window without any.
    fn place_in(window: &NSWindow, hidden: bool) -> Option<bool> {
        let buttons = [
            NSWindowButton::NSWindowCloseButton,
            NSWindowButton::NSWindowMiniaturizeButton,
            NSWindowButton::NSWindowZoomButton,
        ]
        .map(|button| window.standardWindowButton(button));
        let [Some(close), Some(minimize), Some(zoom)] = buttons else {
            return None;
        };
        if window.styleMask().contains(NSWindowStyleMask::FullScreen) {
            return Some(false);
        }
        // The buttons' view is as tall as the system's title bar, which would cut them off.
        // SAFETY: the views belong to the window, which outlives this call on the main thread.
        let bar = unsafe { close.superview().and_then(|bar| bar.superview()) }?;
        let height = f64::from(HEIGHT);
        let full = window.frame().size;
        let frame = NSRect::new(
            NSPoint::new(0.0, full.height - height),
            NSSize::new(full.width, height),
        );
        if bar.frame() != frame {
            // SAFETY: as above.
            unsafe { bar.setFrame(frame) };
        }
        for (at, button) in [close, minimize, zoom].iter().enumerate() {
            let button: &NSView = button;
            // SAFETY: as above.
            if unsafe { button.isHidden() } != hidden {
                button.setHidden(hidden);
            }
            let middle = (height - button.frame().size.height) / 2.0;
            let origin = NSPoint::new(LEFT + APART * at as f64, middle);
            if button.frame().origin != origin {
                // SAFETY: as above.
                unsafe { button.setFrameOrigin(origin) };
            }
        }
        Some(true)
    }
}
