use bevy::camera::{ImageRenderTarget, RenderTarget};
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use ui::UiRoot;

use crate::nav::find;
use crate::toasts::{self, Toasts};
use crate::window_mode::IsImmersive;

/// Shows toasts in the headset, low in view.
pub struct VrToastsPlugin;

impl Plugin for VrToastsPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, spawn)
            .add_systems(Update, draw.after(toasts::show));
    }
}

/// What they're drawn on, by the camera it holds. In the space of the headset's tracking, so
/// walking and turning with the sticks carry it along.
#[derive(Component)]
pub struct ToastQuad(Entity);

/// The image's size, in pixels, and how many are in a logical one.
const PIXELS: UVec2 = UVec2::new(1024, 128);
const SCALE: f32 = 2.0;
/// Around a toast on the image, in logical pixels, which leaves it in the middle.
const BELOW: f32 = 10.0;
// Placeholders for Lucy to tune by hand.
/// In meters. As large as the menu's panel draws the same text.
const WIDTH: f32 = 0.58;
const DISTANCE: f32 = 1.0;
/// How far below the middle of the view, in radians.
const LOW: f32 = 0.38;
/// How fast they catch up with the head: the part of the way left after a second is e to minus it.
const DRIFT: f32 = 4.0;

fn spawn(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let image = images.add(Image::new_target_texture(
        PIXELS.x,
        PIXELS.y,
        TextureFormat::Bgra8UnormSrgb,
        None,
    ));
    let camera = commands
        .spawn((
            Camera2d,
            Camera {
                order: -2,
                is_active: false,
                clear_color: ClearColorConfig::Custom(Color::NONE),
                ..default()
            },
            RenderTarget::Image(ImageRenderTarget {
                handle: image.clone(),
                scale_factor: SCALE,
            }),
        ))
        .id();
    let height = WIDTH * PIXELS.y as f32 / PIXELS.x as f32;
    commands.spawn((
        Name::new("VR toasts"),
        Mesh3d(meshes.add(Rectangle::new(WIDTH, height))),
        MeshMaterial3d(materials.add(StandardMaterial {
            base_color_texture: Some(image),
            unlit: true,
            // As the UI blends onto an image with nothing on it.
            alpha_mode: AlphaMode::Premultiplied,
            ..default()
        })),
        Transform::default(),
        Visibility::Hidden,
        ToastQuad(camera),
    ));
}

fn draw(
    root: Single<(Entity, &UiRoot, &mut Node, Has<UiTargetCamera>), With<Toasts>>,
    quad: Single<(&ToastQuad, &mut Visibility)>,
    mut cameras: Query<&mut Camera>,
    immersive: IsImmersive,
    mut commands: Commands,
) {
    let (root, ui, mut node, on_quad) = root.into_inner();
    let (quad, mut visibility) = quad.into_inner();
    let in_headset = immersive.in_headset();
    if in_headset != on_quad {
        *node = Toasts::node();
        if in_headset {
            node.padding = UiRect::bottom(px(BELOW));
            commands.entity(root).insert(UiTargetCamera(quad.0));
        } else {
            commands.entity(root).remove::<UiTargetCamera>();
        }
    }
    let shown = in_headset && !ui.tree.element(find(&ui.tree, "toast")).hidden;
    if let Ok(mut camera) = cameras.get_mut(quad.0)
        && camera.is_active != shown
    {
        camera.is_active = shown;
    }
    visibility.set_if_neq(match shown {
        true => Visibility::Inherited,
        false => Visibility::Hidden,
    });
}

/// Keeps them at the same distance from the head `H`, drifting to where it looks.
pub fn follow<H: Component>(
    head: Single<&Transform, (With<H>, Without<ToastQuad>)>,
    quad: Single<(&mut Transform, &Visibility), With<ToastQuad>>,
    time: Res<Time<Real>>,
    mut was_shown: Local<bool>,
) {
    let (mut quad, visibility) = quad.into_inner();
    let shown = *visibility != Visibility::Hidden;
    if shown {
        let (yaw, pitch, _) = head.rotation.to_euler(EulerRot::YXZ);
        let toward = Quat::from_euler(EulerRot::YXZ, yaw, pitch - LOW, 0.0);
        let part = match *was_shown {
            true => 1.0 - (-DRIFT * time.delta_secs()).exp(),
            false => 1.0,
        };
        quad.rotation = quad.rotation.slerp(toward, part);
        quad.translation = head.translation + quad.rotation * Vec3::NEG_Z * DISTANCE;
    }
    *was_shown = shown;
}

#[cfg(test)]
mod tests {
    use bevy_mod_xr::session::XrState;
    use place::Text;

    use super::*;
    use crate::menu::tests::exploring;
    use crate::panels::{self, Panel};
    use crate::settings::PanelSizes;
    use crate::toasts::Toast;

    #[test]
    fn a_toast_shows_in_the_headset_until_the_menu_it_names_opens() {
        let mut app = exploring(true);
        app.init_resource::<PanelSizes>();
        app.world_mut().run_system_cached(panels::spawn).unwrap();
        app.add_systems(Update, panels::take_roots);
        app.world_mut().run_system_cached(spawn).unwrap();
        app.add_systems(Update, draw.after(toasts::show));
        let shown = |app: &mut App| {
            (0..2).for_each(|_| app.update());
            let mut quads = app
                .world_mut()
                .query_filtered::<&Visibility, With<ToastQuad>>();
            let in_headset = *quads.single(app.world()).unwrap() != Visibility::Hidden;
            let mut roots = app
                .world_mut()
                .query_filtered::<Has<UiTargetCamera>, With<Toasts>>();
            (in_headset, roots.single(app.world()).unwrap())
        };
        assert_eq!(shown(&mut app), (false, false));
        app.insert_resource(XrState::Running);
        assert_eq!(shown(&mut app), (false, true));
        app.world_mut()
            .write_message(Toast::OpenPanel(Text::menu_button));
        assert_eq!(shown(&mut app), (true, true));
        app.world_mut().resource_mut::<Panel>().open = true;
        assert_eq!(shown(&mut app), (false, true));
        app.insert_resource(XrState::Idle);
        assert_eq!(shown(&mut app), (false, false));
    }
}
