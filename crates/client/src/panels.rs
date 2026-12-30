use bevy::asset::uuid::Uuid;
use bevy::camera::{ImageRenderTarget, NormalizedRenderTarget, RenderTarget};
use bevy::ecs::query::QueryFilter;
use bevy::ecs::system::SystemParam;
use bevy::input::mouse::MouseScrollUnit;
use bevy::input::touch::TouchPhase;
use bevy::picking::hover::HoverMap;
use bevy::picking::pointer::{Location, PointerAction, PointerButton, PointerId, PointerInput};
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use ui::UiRoot;

use crate::settings::{PanelSize, PanelSizes};
use crate::sheets::Sheet;
use crate::toasts::Toasts;
use crate::top_bar::Pieces;
use crate::vr_ui::PanelMenu;

/// The panel the app's UI is drawn on in VR: a camera drawing the UI roots into an image, shown
/// on a quad in the world. It's opened in front of the head and stays put until closed.
#[derive(Resource)]
pub struct Panel {
    pub camera: Entity,
    pub image: Handle<Image>,
    pub quad: Entity,
    pub open: bool,
    /// Whether it shows a Place's page, and not the menu.
    pub page: bool,
    /// Whether a sheet is open over its menu, and not in the window.
    pub sheet: bool,
    pub size: PanelSize,
    /// The pointer's last position on the image, in pixels, if it's on the panel.
    at: Option<Vec2>,
    pressed: Option<PointerButton>,
    /// Where it was pressed, until the laser has moved `STEADY` from there.
    pressed_at: Option<Vec2>,
    /// Whether the trigger was pulled during the grip's press, which then mustn't right-click.
    took_over: bool,
}

/// The image's size, in pixels.
pub const PIXELS: UVec2 = UVec2::new(1280, 800);
// Placeholders for Lucy to tune by hand.
/// How far below the eyes the panel's middle sits, in meters.
const BELOW_EYES: f32 = 0.15;
/// Behind a Place's page. Nothing is behind the menu but the world.
const BACKGROUND: Color = Color::srgb(0.12, 0.12, 0.14);
/// How much larger the menu is drawn than in the window.
pub const MENU_SCALE: f32 = 1.2;
/// Scroll speed at a full stick push, in pixels per second.
const SCROLL: f32 = 900.0;

/// How far the laser moves after a press before the pointer follows, in pixels. Pulling a trigger
/// jerks the hand, and a click has to end on what it began on.
const STEADY: f32 = 24.0;

/// The VR laser's picking pointer.
pub const LASER: PointerId = PointerId::Custom(Uuid::from_u128(0x006c_6173_6572));

impl Panel {
    /// Whether the menu, or a sheet over it, is open, and not a Place's page.
    pub fn shows_menu(&self) -> bool {
        self.open && !self.page
    }

    pub fn height(&self) -> f32 {
        self.size.width * PIXELS.y as f32 / PIXELS.x as f32
    }

    fn target(&self) -> ImageRenderTarget {
        ImageRenderTarget {
            handle: self.image.clone(),
            scale_factor: if self.page { 1.0 } else { MENU_SCALE },
        }
    }

    /// `position` is a pixel on the image.
    fn location(&self, position: Vec2) -> Location {
        let target = self.target();
        Location {
            position: position / target.scale_factor,
            target: NormalizedRenderTarget::Image(target),
        }
    }

    /// Turns to a Place's page, or to the menu.
    pub fn turn_to(&mut self, page: bool, pointer: &mut MessageWriter<PointerInput>) {
        if self.page != page {
            self.release(pointer);
            self.point(None, pointer);
            self.page = page;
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
        if at == self.at || (at.is_none() && self.pressed.is_some()) {
            return;
        }
        if let (Some(from), Some(at)) = (self.pressed_at, at)
            && at.distance(from) < STEADY
        {
            return;
        }
        self.pressed_at = None;
        // Off the panel is outside the image, which ends hovering.
        let off = Vec2::splat(-1.0);
        let delta = (at.unwrap_or(off) - self.at.unwrap_or(off)) / self.target().scale_factor;
        self.at = at;
        pointer.write(PointerInput::new(
            LASER,
            self.location(at.unwrap_or(off)),
            PointerAction::Move { delta },
        ));
    }

    pub fn pressed(&self) -> Option<PointerButton> {
        self.pressed
    }

    /// Presses where the laser is. A press only lands on the panel. The trigger's takes over from
    /// the grip's, since gripping a controller firmly can press that.
    pub fn press(&mut self, button: PointerButton, pointer: &mut MessageWriter<PointerInput>) {
        if self.pressed == Some(button) || self.pressed == Some(PointerButton::Primary) {
            return;
        }
        let Some(at) = self.at.filter(|_| self.open) else {
            return;
        };
        self.took_over = self.pressed.is_some();
        self.pressed = Some(button);
        self.pressed_at = Some(at);
        pointer.write(PointerInput::new(
            LASER,
            self.location(at),
            PointerAction::Press(button),
        ));
    }

    pub fn release(&mut self, pointer: &mut MessageWriter<PointerInput>) {
        let Some(button) = self.pressed.take() else {
            return;
        };
        self.pressed_at = None;
        let at = self.at.unwrap_or(Vec2::splat(-1.0));
        pointer.write(PointerInput::new(
            LASER,
            self.location(at),
            PointerAction::Release(button),
        ));
        // Not on taking over: a cancel ends hovering for its frame, and the press would miss.
        if std::mem::take(&mut self.took_over) {
            pointer.write(PointerInput::new(
                LASER,
                self.location(at),
                PointerAction::Cancel,
            ));
        }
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

/// What shows on the panel's image, most of which can be clear.
#[derive(SystemParam)]
pub struct Showing<'w, 's> {
    nodes: Query<
        'w,
        's,
        (
            &'static ComputedNode,
            &'static UiGlobalTransform,
            &'static BackgroundColor,
            &'static InheritedVisibility,
            &'static ComputedUiTargetCamera,
            Option<&'static CalculatedClip>,
        ),
    >,
}

impl Showing<'_, '_> {
    /// Whether anything with a background is at `pixel`.
    pub fn at(&self, panel: &Panel, pixel: Vec2) -> bool {
        self.nodes
            .iter()
            .any(|(node, at, background, visible, camera, clip)| {
                camera.get() == Some(panel.camera)
                    && visible.get()
                    && !background.0.is_fully_transparent()
                    && node.contains_point(*at, pixel)
                    && clip.is_none_or(|clip| clip.contains_point(pixel))
            })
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
        // As the UI blends onto an image with nothing on it.
        alpha_mode: AlphaMode::Premultiplied,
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
        page: false,
        sheet: false,
        size: sizes.menu,
        at: None,
        pressed: None,
        pressed_at: None,
        took_over: false,
    });
}

/// Draws Places' pages on the panel instead of the window, and a sheet while it's open there.
pub fn take_roots(
    panel: Res<Panel>,
    roots: Query<
        (Entity, Has<UiTargetCamera>, Has<Pieces>, Has<Sheet>),
        (With<UiRoot>, Without<PanelMenu>, Without<Toasts>),
    >,
    mut commands: Commands,
) {
    for (root, taken, own, sheet) in &roots {
        let take = !own || (sheet && panel.sheet);
        if take && !taken {
            commands.entity(root).insert(UiTargetCamera(panel.camera));
        } else if taken && !take {
            commands.entity(root).remove::<UiTargetCamera>();
        }
    }
}

/// Bevy only counts what the mouse is on as hovered, so while the laser is on the panel, this runs
/// before and after Bevy looks, to have it look at the laser instead.
pub fn trade_with_mouse(panel: Res<Panel>, mut hovers: ResMut<HoverMap>) {
    if panel.at.is_none() {
        return;
    }
    let (mouse, laser) = (hovers.remove(&PointerId::Mouse), hovers.remove(&LASER));
    hovers.extend(laser.map(|laser| (PointerId::Mouse, laser)));
    hovers.extend(mouse.map(|mouse| (LASER, mouse)));
}

/// Gives the window back what the panel took.
pub fn give_back_roots(
    roots: Query<Entity, (With<UiRoot>, Without<PanelMenu>, Without<Toasts>)>,
    mut commands: Commands,
) {
    for root in &roots {
        commands.entity(root).remove::<UiTargetCamera>();
    }
}

/// Shows the panel while it's open, at its size.
pub fn show(
    panel: Res<Panel>,
    mut cameras: Query<(&mut Camera, &mut RenderTarget, &mut Projection)>,
    mut quads: Query<(&mut Visibility, &mut Transform)>,
) {
    if !panel.is_changed() {
        return;
    }
    if let Ok((mut camera, mut target, mut projection)) = cameras.get_mut(panel.camera) {
        camera.is_active = panel.open;
        let behind = if panel.page { BACKGROUND } else { Color::NONE };
        camera.clear_color = ClearColorConfig::Custom(behind);
        let wanted = panel.target();
        let scaled = matches!(&*target, RenderTarget::Image(old) if *old == wanted);
        if !scaled {
            *target = RenderTarget::Image(wanted);
            // Bevy doesn't look at a changed target until something else changes.
            projection.set_changed();
        }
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
    struct Clicked(Vec<PointerButton>);

    type Step = fn(&mut Panel, &mut MessageWriter<PointerInput>, Vec2);

    /// The buttons that click something 40 pixels wide in the middle of the panel, with a frame
    /// for each step.
    fn clicks(steps: &[Step]) -> Vec<PointerButton> {
        use bevy::ecs::system::RunSystemOnce;
        use bevy::picking::events::PointerClick;
        let mut app = crate::places::tests::app();
        app.init_resource::<Clicked>()
            .init_resource::<PanelSizes>()
            .add_systems(Startup, spawn)
            .add_systems(Update, show);
        app.update();
        let mut panel = app.world_mut().resource_mut::<Panel>();
        panel.open = true;
        panel.page = true;
        let camera = panel.camera;
        let corner = (PIXELS.as_vec2() - 40.0) / 2.0;
        app.world_mut()
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(corner.x),
                    top: px(corner.y),
                    width: px(40),
                    height: px(40),
                    ..default()
                },
                UiTargetCamera(camera),
            ))
            .observe(|click: On<PointerClick>, mut clicked: ResMut<Clicked>| {
                clicked.0.push(click.button);
            });
        app.update();
        for &step in steps {
            app.world_mut()
                .run_system_once(
                    move |mut panel: ResMut<Panel>, mut pointer: MessageWriter<PointerInput>| {
                        step(&mut panel, &mut pointer, PIXELS.as_vec2() / 2.0);
                    },
                )
                .unwrap();
            app.update();
        }
        app.update();
        app.world().resource::<Clicked>().0.clone()
    }

    #[test]
    fn a_trigger_pull_that_jerks_the_laser_off_a_button_still_clicks_it() {
        let clicked = clicks(&[
            |panel, pointer, middle| panel.point(Some(middle + Vec2::X * 15.0), pointer),
            |panel, pointer, _| panel.press(PointerButton::Primary, pointer),
            |panel, pointer, middle| panel.point(Some(middle + Vec2::X * 35.0), pointer),
            |panel, pointer, _| panel.release(pointer),
        ]);
        assert_eq!(clicked, [PointerButton::Primary]);
    }

    #[test]
    fn a_trigger_pulled_while_gripping_clicks_and_doesnt_right_click() {
        let clicked = clicks(&[
            |panel, pointer, middle| panel.point(Some(middle), pointer),
            |panel, pointer, _| panel.press(PointerButton::Secondary, pointer),
            |panel, pointer, _| panel.press(PointerButton::Primary, pointer),
            |panel, pointer, _| panel.release(pointer),
            |panel, pointer, _| panel.press(PointerButton::Primary, pointer),
            |panel, pointer, _| panel.release(pointer),
        ]);
        assert_eq!(clicked, [PointerButton::Primary; 2]);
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
                    panel.press(PointerButton::Primary, &mut pointer);
                },
            )
            .unwrap();
        app.update();
        app.update();
        assert_eq!(app.world().resource::<Pressed>().0, [LASER]);
    }
}
