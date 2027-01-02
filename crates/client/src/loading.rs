use bevy::prelude::*;

use crate::faces::{Face, FaceNode};
use crate::places::{Place, Status, Traveling};
use crate::player::Arriving;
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

/// Over a UI-only Place's page, and under the top bar.
const LAYER: i32 = -1;
/// In logical pixels.
const SIZE: Vec2 = Vec2::new(60.0, 80.0);
const MARGIN: f32 = 40.0;

fn spawn(mut faces: ResMut<Assets<FaceNode>>, mut commands: Commands) {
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
            Node {
                position_type: PositionType::Absolute,
                right: px(MARGIN),
                bottom: px(MARGIN),
                width: px(SIZE.x),
                height: px(SIZE.y),
                ..default()
            },
            MaterialNode(faces.add(FaceNode::new(Face::Loading, SIZE * 2.0 / SIZE.y))),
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

fn show(loading: Res<Loading>, mut screen: Single<&mut Visibility, With<Screen>>) {
    screen.set_if_neq(match loading.0 {
        true => Visibility::Inherited,
        false => Visibility::Hidden,
    });
}
