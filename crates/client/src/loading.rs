use bevy::prelude::*;

use crate::places::{Place, Status, Traveling};
use crate::player::Arriving;
use crate::portals::pulse;
use crate::ready::Ready;

/// Covers the window while the Place the player is in or going to can't be drawn yet. In VR,
/// `vr` does the same to the headset's view.
pub struct LoadingPlugin;

impl Plugin for LoadingPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Loading>()
            .add_systems(Startup, spawn)
            .add_systems(
                Update,
                (update, show).chain().after(Traveling).before(Arriving),
            );
    }
}

/// Whether the loading screen is up. The player can't move meanwhile.
#[derive(Resource, Default, PartialEq)]
pub struct Loading(pub bool);

pub fn loading(loading: Res<Loading>) -> bool {
    loading.0
}

#[derive(Component)]
struct Screen;

/// The rectangle, like a Portal that's loading.
#[derive(Component)]
struct Rectangle;

/// Over a UI-only Place's page, and under the address bar.
const LAYER: i32 = -1;
/// In logical pixels.
const SIZE: Vec2 = Vec2::new(60.0, 80.0);
const MARGIN: f32 = 40.0;
const COLOR: Color = Color::srgb(0.4, 0.7, 1.0);

fn spawn(mut commands: Commands) {
    commands
        .spawn((
            Name::new("Loading screen"),
            Screen,
            Node {
                position_type: PositionType::Absolute,
                width: percent(100),
                height: percent(100),
                ..default()
            },
            BackgroundColor(Color::BLACK),
            GlobalZIndex(LAYER),
            Visibility::Hidden,
        ))
        .with_child((
            Rectangle,
            Node {
                position_type: PositionType::Absolute,
                right: px(MARGIN),
                bottom: px(MARGIN),
                width: px(SIZE.x),
                height: px(SIZE.y),
                ..default()
            },
            BackgroundColor(COLOR),
        ));
}

fn update(
    status: Res<Status>,
    unready: Query<(), (With<Place>, Without<Ready>)>,
    mut loading: ResMut<Loading>,
) {
    let current = status.current.as_ref();
    let up = status.loading.is_some() || current.is_some_and(|c| unready.contains(c.root));
    loading.set_if_neq(Loading(up));
}

fn show(
    time: Res<Time>,
    loading: Res<Loading>,
    mut screen: Single<&mut Visibility, With<Screen>>,
    mut rectangle: Single<&mut BackgroundColor, With<Rectangle>>,
) {
    if !loading.0 {
        screen.set_if_neq(Visibility::Hidden);
        return;
    }
    screen.set_if_neq(Visibility::Inherited);
    rectangle.0 = COLOR.with_alpha(0.25 + 0.75 * pulse(time.elapsed_secs()));
}
