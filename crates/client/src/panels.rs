use bevy::asset::uuid::Uuid;
use bevy::camera::{ImageRenderTarget, NormalizedRenderTarget, RenderTarget};
use bevy::ecs::query::QueryFilter;
use bevy::input::mouse::MouseScrollUnit;
use bevy::input::touch::TouchPhase;
use bevy::picking::pointer::{Location, PointerAction, PointerButton, PointerId, PointerInput};
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use ui::UiRoot;

use crate::settings::{PanelSize, PanelSizes};

/// The panel the app's UI is drawn on in VR: a camera drawing the UI roots into an image, shown
/// on a quad in the world. It's opened in front of the head and stays put until closed.
#[derive(Resource)]
pub struct Panel {
    pub camera: Entity,
    pub image: Handle<Image>,
    pub quad: Entity,
    pub open: bool,
    pub size: PanelSize,
    /// The pointer's last position on the image, in pixels, if it's on the panel.
    at: Option<Vec2>,
    pressed: bool,
}

/// The image's size, in pixels.
pub const PIXELS: UVec2 = UVec2::new(1280, 800);
// Placeholders for Lucy to tune by hand.
/// How far below the eyes the panel's middle sits, in meters.
const BELOW_EYES: f32 = 0.15;
const BACKGROUND: Color = Color::srgb(0.12, 0.12, 0.14);
/// Scroll speed at a full stick push, in pixels per second.
const SCROLL: f32 = 900.0;

/// The VR laser's picking pointer.
pub const LASER: PointerId = PointerId::Custom(Uuid::from_u128(0x006c_6173_6572));

impl Panel {
    pub fn height(&self) -> f32 {
        self.size.width * PIXELS.y as f32 / PIXELS.x as f32
    }

    fn location(&self, position: Vec2) -> Location {
        Location {
            target: NormalizedRenderTarget::Image(ImageRenderTarget {
                handle: self.image.clone(),
                scale_factor: 1.0,
            }),
            position,
        }
    }

    /// Opens the panel in front of `head`, level, facing it.
    pub fn open<F: QueryFilter>(
        &mut self,
        head: &GlobalTransform,
        transforms: &mut Query<&mut Transform, F>,
    ) {
        let forward = Vec3::new(head.forward().x, 0.0, head.forward().z).normalize_or(Vec3::NEG_Z);
        self.place(head.translation(), forward, transforms);
    }

    /// Opens the panel at its distance in front of `eyes`, a little below them, facing back.
    /// `forward` is level.
    pub fn place<F: QueryFilter>(
        &mut self,
        eyes: Vec3,
        forward: Vec3,
        transforms: &mut Query<&mut Transform, F>,
    ) {
        let middle = eyes + forward * self.size.distance - Vec3::Y * BELOW_EYES;
        if let Ok(mut quad) = transforms.get_mut(self.quad) {
            quad.translation = middle;
            // The quad faces +Z, so it faces the head when its -Z points away.
            quad.look_to(forward, Vec3::Y);
        }
        self.open = true;
    }

    /// Moves the laser to `at`, a pixel on the image, or off the panel, and sends what changed.
    /// While pressed, leaving the panel keeps the last pixel, as a mouse does leaving the window,
    /// so a drag doesn't jump to the edge.
    pub fn point(&mut self, at: Option<Vec2>, pointer: &mut MessageWriter<PointerInput>) {
        if at == self.at || (at.is_none() && self.pressed) {
            return;
        }
        // Off the panel is outside the image, which ends hovering.
        let off = Vec2::splat(-1.0);
        let delta = at.unwrap_or(off) - self.at.unwrap_or(off);
        self.at = at;
        pointer.write(PointerInput::new(
            LASER,
            self.location(at.unwrap_or(off)),
            PointerAction::Move { delta },
        ));
    }

    /// Presses where the laser is. A press only lands on the panel.
    pub fn press(&mut self, pointer: &mut MessageWriter<PointerInput>) {
        if self.pressed {
            return;
        }
        let Some(at) = self.at.filter(|_| self.open) else {
            return;
        };
        self.pressed = true;
        pointer.write(PointerInput::new(
            LASER,
            self.location(at),
            PointerAction::Press(PointerButton::Primary),
        ));
    }

    pub fn release(&mut self, pointer: &mut MessageWriter<PointerInput>) {
        if !self.pressed {
            return;
        }
        self.pressed = false;
        let at = self.at.unwrap_or(Vec2::splat(-1.0));
        pointer.write(PointerInput::new(
            LASER,
            self.location(at),
            PointerAction::Release(PointerButton::Primary),
        ));
    }

    /// Scrolls at the laser by a stick's push, from -1 to 1, over `seconds`.
    pub fn scroll(&self, push: f32, seconds: f32, pointer: &mut MessageWriter<PointerInput>) {
        let Some(at) = self.at else { return };
        pointer.write(PointerInput::new(
            LASER,
            self.location(at),
            PointerAction::Scroll {
                unit: MouseScrollUnit::Pixel,
                x: 0.0,
                y: push * SCROLL * seconds,
                phase: TouchPhase::Moved,
            },
        ));
    }

    /// Closes the panel, letting go of any press and ending hovering.
    pub fn close(&mut self, pointer: &mut MessageWriter<PointerInput>) {
        self.release(pointer);
        self.point(None, pointer);
        self.open = false;
    }
}

/// Where a ray from `origin` along `direction` hits the front of the panel's quad, a unit square
/// scaled to size, as a pixel on its image, and how far from `origin` that is.
pub fn hit(quad: &GlobalTransform, origin: Vec3, direction: Vec3) -> Option<(Vec2, f32)> {
    let to_local = quad.affine().inverse();
    let o = to_local.transform_point3(origin);
    let d = to_local.transform_vector3(direction);
    if o.z <= 0.0 || d.z >= 0.0 {
        return None;
    }
    let p = o - d * (o.z / d.z);
    if p.x.abs() > 0.5 || p.y.abs() > 0.5 {
        return None;
    }
    let pixel = Vec2::new(p.x + 0.5, 0.5 - p.y) * PIXELS.as_vec2();
    Some((pixel, quad.transform_point(p).distance(origin)))
}

pub fn spawn(
    sizes: Res<PanelSizes>,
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
                order: -1,
                is_active: false,
                clear_color: ClearColorConfig::Custom(BACKGROUND),
                ..default()
            },
            RenderTarget::Image(image.clone().into()),
        ))
        .id();
    let material = materials.add(StandardMaterial {
        base_color_texture: Some(image.clone()),
        unlit: true,
        ..default()
    });
    let quad = commands
        .spawn((
            Name::new("UI panel"),
            Mesh3d(meshes.add(Rectangle::new(1.0, 1.0))),
            MeshMaterial3d(material),
            Transform::default(),
            Visibility::Hidden,
        ))
        .id();
    commands.spawn(LASER);
    commands.insert_resource(Panel {
        camera,
        image,
        quad,
        open: false,
        size: sizes.menu,
        at: None,
        pressed: false,
    });
}

/// Draws the UI roots on the panel instead of the desktop window.
pub fn take_roots(
    panel: Res<Panel>,
    roots: Query<Entity, (With<UiRoot>, Without<UiTargetCamera>)>,
    mut commands: Commands,
) {
    for root in &roots {
        commands.entity(root).insert(UiTargetCamera(panel.camera));
    }
}

/// Gives the UI roots back to the desktop window.
pub fn give_back_roots(roots: Query<Entity, With<UiRoot>>, mut commands: Commands) {
    for root in &roots {
        commands.entity(root).remove::<UiTargetCamera>();
    }
}

/// Shows the panel while it's open, at its size.
pub fn show(
    panel: Res<Panel>,
    mut cameras: Query<&mut Camera>,
    mut quads: Query<(&mut Visibility, &mut Transform)>,
) {
    if !panel.is_changed() {
        return;
    }
    if let Ok(mut camera) = cameras.get_mut(panel.camera) {
        camera.is_active = panel.open;
    }
    if let Ok((mut visibility, mut transform)) = quads.get_mut(panel.quad) {
        *visibility = if panel.open {
            Visibility::Visible
        } else {
            Visibility::Hidden
        };
        transform.scale = Vec3::new(panel.size.width, panel.height(), 1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Vec2, b: Vec2) -> bool {
        a.distance(b) < 1.0
    }

    #[test]
    fn a_ray_at_the_quads_corners_and_middle_lands_on_the_images_corners_and_middle() {
        let quad = GlobalTransform::from(
            Transform::from_xyz(0.0, 1.5, -2.0).with_scale(Vec3::new(2.0, 1.25, 1.0)),
        );
        let px = PIXELS.as_vec2();
        let aim = |x: f32, y: f32| {
            let origin = Vec3::new(0.0, 1.5, 0.0);
            hit(&quad, origin, Vec3::new(x, 1.5 + y, -2.0) - origin)
        };
        let (middle, distance) = aim(0.0, 0.0).unwrap();
        assert!(close(middle, px / 2.0), "{middle}");
        assert!((distance - 2.0).abs() < 1e-4);
        assert!(close(aim(-0.999, 0.624).unwrap().0, Vec2::ZERO));
        assert!(close(aim(0.999, -0.624).unwrap().0, px));
        assert!(aim(1.1, 0.0).is_none());
    }

    #[test]
    fn a_ray_from_behind_the_quad_misses_it() {
        let quad = GlobalTransform::from(Transform::from_xyz(0.0, 0.0, -2.0));
        let origin = Vec3::new(0.0, 0.0, -4.0);
        assert!(hit(&quad, origin, Vec3::Z).is_none());
    }

    #[derive(Resource, Default)]
    struct Pressed(Vec<PointerId>);

    #[test]
    fn the_laser_presses_ui_drawn_on_the_panel() {
        use bevy::ecs::system::RunSystemOnce;
        use bevy::picking::events::PointerPress;
        let mut app = crate::places::tests::app();
        app.init_resource::<Pressed>()
            .init_resource::<PanelSizes>()
            .add_systems(Startup, spawn)
            .add_systems(Update, show);
        app.update();
        let camera = app.world().resource::<Panel>().camera;
        app.world_mut()
            .spawn((
                Node {
                    width: percent(100),
                    height: percent(100),
                    ..default()
                },
                UiTargetCamera(camera),
            ))
            .observe(|press: On<PointerPress>, mut pressed: ResMut<Pressed>| {
                pressed.0.push(press.pointer.id);
            });
        app.update();
        app.world_mut()
            .run_system_once(
                |mut panel: ResMut<Panel>, mut pointer: MessageWriter<PointerInput>| {
                    panel.open = true;
                    panel.point(Some(PIXELS.as_vec2() / 2.0), &mut pointer);
                    panel.press(&mut pointer);
                },
            )
            .unwrap();
        app.update();
        app.update();
        assert_eq!(app.world().resource::<Pressed>().0, [LASER]);
    }
}
