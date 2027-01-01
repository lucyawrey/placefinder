use bevy::asset::uuid::Uuid;
use bevy::camera::{ImageRenderTarget, NormalizedRenderTarget, RenderTarget};
use bevy::ecs::query::QueryFilter;
use bevy::ecs::system::SystemParam;
use bevy::input::mouse::MouseScrollUnit;
use bevy::input::touch::TouchPhase;
use bevy::input_focus::InputFocus;
use bevy::picking::hover::HoverMap;
use bevy::picking::pointer::{Location, PointerAction, PointerButton, PointerId, PointerInput};
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use ui::UiRoot;

use crate::keyboard::{self, Keyboard};
use crate::settings::{PanelSize, PanelSizes};
use crate::sheets::Sheet;
use crate::toasts::Toasts;
use crate::top_bar::Pieces;
use crate::vr_ui::PanelMenu;

/// An image the UI system draws on, shown on a quad in the world.
pub struct Surface {
    pub camera: Entity,
    pub image: Handle<Image>,
    pub quad: Entity,
    pixels: UVec2,
    scale: f32,
}

impl Surface {
    fn target(&self) -> ImageRenderTarget {
        ImageRenderTarget {
            handle: self.image.clone(),
            scale_factor: self.scale,
        }
    }

    /// Where a pixel of the image is in the world.
    #[cfg(test)]
    pub fn spot(&self, quad: &GlobalTransform, pixel: Vec2) -> Vec3 {
        let Vec2 { x, y } = pixel / self.pixels.as_vec2();
        quad.transform_point(Vec3::new(x - 0.5, 0.5 - y, 0.0))
    }
}

#[derive(SystemParam)]
pub struct SurfaceSpawner<'w, 's> {
    pub commands: Commands<'w, 's>,
    images: ResMut<'w, Assets<Image>>,
    meshes: ResMut<'w, Assets<Mesh>>,
    materials: ResMut<'w, Assets<StandardMaterial>>,
}

impl SurfaceSpawner<'_, '_> {
    /// A hidden one, `size` meters large, with `scale` of its `pixels` to a logical one.
    pub fn spawn(&mut self, name: &'static str, pixels: UVec2, scale: f32, size: Vec2) -> Surface {
        let image = self.images.add(Image::new_target_texture(
            pixels.x,
            pixels.y,
            TextureFormat::Bgra8UnormSrgb,
            None,
        ));
        let material = self.materials.add(StandardMaterial {
            base_color_texture: Some(image.clone()),
            unlit: true,
            // As the UI blends onto an image with nothing on it.
            alpha_mode: AlphaMode::Premultiplied,
            ..default()
        });
        let quad = self
            .commands
            .spawn((
                Name::new(name),
                Mesh3d(self.meshes.add(Rectangle::new(1.0, 1.0))),
                MeshMaterial3d(material),
                Transform::from_scale(size.extend(1.0)),
                Visibility::Hidden,
            ))
            .id();
        let mut surface = Surface {
            camera: Entity::PLACEHOLDER,
            image,
            quad,
            pixels,
            scale,
        };
        surface.camera = self
            .commands
            .spawn((
                Camera2d,
                Camera {
                    order: -1,
                    is_active: false,
                    clear_color: ClearColorConfig::Custom(Color::NONE),
                    ..default()
                },
                RenderTarget::Image(surface.target()),
            ))
            .id();
        surface
    }
}

/// What a laser can be on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    Panel,
    Keyboard,
}

/// A hand's laser.
#[derive(Default)]
struct Laser {
    /// Where its pointer last was, in pixels of the image, if it's on one.
    at: Option<(Target, Vec2)>,
    /// Whether it lands on one now, which it may not while a drag goes on past the edge.
    lands: bool,
    pressed: Option<PointerButton>,
    /// Where it was pressed, until the laser has moved `STEADY` from there.
    pressed_at: Option<Vec2>,
    /// Whether the trigger was pulled during the grip's press, which then mustn't right-click.
    took_over: bool,
}

/// The panel the app's UI is drawn on in VR, opened in front of the head, where it stays until
/// closed, and the keyboard below it.
#[derive(Resource)]
pub struct Panel {
    pub surface: Surface,
    pub open: bool,
    /// Whether it shows a Place's page, and not the menu.
    pub page: bool,
    /// Whether a sheet is open over its menu, and not in the window.
    pub sheet: bool,
    /// Whether a trigger was pulled this frame, on the panel or not.
    pub pulled: bool,
    pub size: PanelSize,
    pub keyboard: Surface,
    /// Whether the keyboard is open.
    pub typing: bool,
    /// The left hand's, then the right's.
    lasers: [Laser; 2],
    /// The hand whose trigger was pulled last, which alone has a laser unless the keyboard is open.
    hand: usize,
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

/// The VR lasers' picking pointers, the left hand's and the right's.
pub const LASERS: [PointerId; 2] = [
    PointerId::Custom(Uuid::from_u128(0x6c65_6674)),
    PointerId::Custom(Uuid::from_u128(0x0072_6967_6874)),
];

impl Panel {
    /// Whether the menu, or a sheet over it, is open, and not a Place's page.
    pub fn shows_menu(&self) -> bool {
        self.open && !self.page
    }

    pub fn height(&self) -> f32 {
        self.size.width * PIXELS.y as f32 / PIXELS.x as f32
    }

    /// Whether the hand's laser is on something, which its stick is then for.
    pub fn holds(&self, hand: usize) -> bool {
        self.lasers[hand].lands
    }

    fn surface(&self, on: Target) -> &Surface {
        match on {
            Target::Panel => &self.surface,
            Target::Keyboard => &self.keyboard,
        }
    }

    fn send(
        &self,
        hand: usize,
        at: Option<(Target, Vec2)>,
        action: PointerAction,
        pointer: &mut MessageWriter<PointerInput>,
    ) {
        // Off both is outside the panel's image, which ends hovering.
        let (on, at) = at.unwrap_or((Target::Panel, Vec2::splat(-1.0)));
        let target = self.surface(on).target();
        let location = Location {
            position: at / target.scale_factor,
            target: NormalizedRenderTarget::Image(target),
        };
        pointer.write(PointerInput::new(LASERS[hand], location, action));
    }

    /// Turns to a Place's page, or to the menu.
    pub fn turn_to(&mut self, page: bool, pointer: &mut MessageWriter<PointerInput>) {
        if self.page != page {
            self.let_go(pointer);
            self.page = page;
            self.surface.scale = if page { 1.0 } else { MENU_SCALE };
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
        if let Ok(mut quad) = transforms.get_mut(self.surface.quad) {
            quad.translation = middle;
            // The quad faces +Z, so it faces the head when its -Z points away.
            quad.look_to(forward, Vec3::Y);
        }
        self.open = true;
    }

    /// Moves a hand's laser to `at`, a pixel on an image, or off them, and sends what changed.
    /// While pressed, leaving keeps the last pixel, as a mouse does leaving the window, so a drag
    /// doesn't jump to the edge.
    pub fn point(
        &mut self,
        hand: usize,
        at: Option<(Target, Vec2)>,
        pointer: &mut MessageWriter<PointerInput>,
    ) {
        let laser = &mut self.lasers[hand];
        laser.lands = at.is_some();
        if at == laser.at || (at.is_none() && laser.pressed.is_some()) {
            return;
        }
        if let (Some(from), Some((_, at))) = (laser.pressed_at, at)
            && at.distance(from) < STEADY
        {
            return;
        }
        laser.pressed_at = None;
        let was = std::mem::replace(&mut laser.at, at);
        let [was, is] = [was, at].map(|at| at.map_or(Vec2::splat(-1.0), |(_, at)| at));
        let on = at.map_or(Target::Panel, |(on, _)| on);
        let delta = (is - was) / self.surface(on).scale;
        self.send(hand, at, PointerAction::Move { delta }, pointer);
    }

    /// Presses where a hand's laser is, if it's on something. The trigger's takes over from the
    /// grip's, since gripping a controller firmly can press that.
    pub fn press(
        &mut self,
        hand: usize,
        button: PointerButton,
        pointer: &mut MessageWriter<PointerInput>,
    ) {
        let laser = &mut self.lasers[hand];
        if laser.pressed == Some(button) || laser.pressed == Some(PointerButton::Primary) {
            return;
        }
        let Some(at) = laser.at.filter(|_| self.open) else {
            return;
        };
        laser.took_over = laser.pressed.is_some();
        laser.pressed = Some(button);
        laser.pressed_at = Some(at.1);
        self.send(hand, Some(at), PointerAction::Press(button), pointer);
    }

    pub fn release(&mut self, hand: usize, pointer: &mut MessageWriter<PointerInput>) {
        let laser = &mut self.lasers[hand];
        let Some(button) = laser.pressed.take() else {
            return;
        };
        laser.pressed_at = None;
        let (at, took_over) = (laser.at, std::mem::take(&mut laser.took_over));
        self.send(hand, at, PointerAction::Release(button), pointer);
        // Not on taking over: a cancel ends hovering for its frame, and the press would miss.
        if took_over {
            self.send(hand, at, PointerAction::Cancel, pointer);
        }
    }

    /// Lets go of any press and ends hovering, for both hands.
    pub fn let_go(&mut self, pointer: &mut MessageWriter<PointerInput>) {
        for hand in 0..2 {
            self.release(hand, pointer);
            self.point(hand, None, pointer);
        }
    }

    /// Does the same for hands on the keyboard, as it closes.
    pub fn let_go_keys(&mut self, pointer: &mut MessageWriter<PointerInput>) {
        for hand in 0..2 {
            if matches!(self.lasers[hand].at, Some((Target::Keyboard, _))) {
                self.release(hand, pointer);
                self.point(hand, None, pointer);
            }
        }
    }

    /// Scrolls at a hand's laser, if it's on the panel, by a stick's push, from -1 to 1, over
    /// `seconds`.
    pub fn scroll(
        &self,
        hand: usize,
        push: f32,
        seconds: f32,
        pointer: &mut MessageWriter<PointerInput>,
    ) {
        let at = self.lasers[hand].at;
        if !matches!(at, Some((Target::Panel, _))) {
            return;
        }
        let scroll = PointerAction::Scroll {
            unit: MouseScrollUnit::Pixel,
            x: 0.0,
            y: push * SCROLL * seconds,
            phase: TouchPhase::Moved,
        };
        self.send(hand, at, scroll, pointer);
    }

    pub fn close(&mut self, pointer: &mut MessageWriter<PointerInput>) {
        self.let_go(pointer);
        self.open = false;
        self.pulled = false;
    }
}

/// What shows on the images, most of which can be clear.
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
    pub fn at(&self, surface: &Surface, pixel: Vec2) -> bool {
        self.nodes
            .iter()
            .any(|(node, at, background, visible, camera, clip)| {
                camera.get() == Some(surface.camera)
                    && visible.get()
                    && !background.0.is_fully_transparent()
                    && node.contains_point(*at, pixel)
                    && clip.is_none_or(|clip| clip.contains_point(pixel))
            })
    }
}

/// Where a ray hits the front of a quad, a unit square scaled to size, as a pixel on its image of
/// `pixels`, and how far away that is.
fn hit(quad: &GlobalTransform, pixels: UVec2, ray: Ray3d) -> Option<(Vec2, f32)> {
    let to_local = quad.affine().inverse();
    let o = to_local.transform_point3(ray.origin);
    let d = to_local.transform_vector3(*ray.direction);
    if o.z <= 0.0 || d.z >= 0.0 {
        return None;
    }
    let p = o - d * (o.z / d.z);
    if p.x.abs() > 0.5 || p.y.abs() > 0.5 {
        return None;
    }
    let pixel = Vec2::new(p.x + 0.5, 0.5 - p.y) * pixels.as_vec2();
    Some((pixel, quad.transform_point(p).distance(ray.origin)))
}

#[derive(Clone, Copy, Default)]
pub struct Button {
    /// Whether it went down just now.
    pub pressed: bool,
    pub held: bool,
}

pub struct Hand {
    pub aim: Ray3d,
    pub trigger: Button,
    pub grip: Button,
}

/// What the hands do to the panel and the keyboard.
#[derive(SystemParam)]
pub struct Hands<'w, 's> {
    panel: ResMut<'w, Panel>,
    showing: Showing<'w, 's>,
    quads: Query<'w, 's, &'static GlobalTransform>,
    focus: ResMut<'w, InputFocus>,
    pointer: MessageWriter<'w, PointerInput>,
}

impl Hands<'_, '_> {
    /// Points both hands' lasers and presses with them. Returns how far away each lands, or
    /// infinity, if that hand has one.
    pub fn act(&mut self, hands: [Hand; 2]) -> [Option<f32>; 2] {
        self.panel.pulled = hands.iter().any(|hand| hand.trigger.pressed);
        for (hand, Hand { trigger, .. }) in hands.iter().enumerate() {
            if trigger.pressed {
                self.panel.hand = hand;
            }
        }
        let [left, right] = hands;
        [self.act_with(0, left), self.act_with(1, right)]
    }

    /// For when the hands aren't the app's.
    pub fn rest(&mut self) -> [Option<f32>; 2] {
        self.panel.pulled = false;
        self.panel.let_go(&mut self.pointer);
        [None; 2]
    }

    fn act_with(&mut self, hand: usize, does: Hand) -> Option<f32> {
        let Hands { panel, pointer, .. } = self;
        if !panel.open || !(panel.typing || hand == panel.hand) {
            panel.release(hand, pointer);
            panel.point(hand, None, pointer);
            return None;
        }
        let hit = self.hit(hand, does.aim);
        let Hands { panel, pointer, .. } = self;
        panel.point(hand, hit.map(|(at, _)| at), pointer);
        let on = hit.map(|((on, _), _)| on);
        let pressed = panel.lasers[hand].pressed;
        // Only a trigger pulled on something presses, not one held while sweeping onto it.
        if does.trigger.pressed {
            if on == Some(Target::Panel) {
                panel.release(1 - hand, pointer);
            }
            panel.press(hand, PointerButton::Primary, pointer);
            if on.is_none() && !panel.typing {
                // As a click beside it does in the window, this closes a right-click menu.
                self.focus.clear();
            }
        } else if does.grip.pressed && on == Some(Target::Panel) {
            panel.press(hand, PointerButton::Secondary, pointer);
        } else if !match pressed {
            Some(PointerButton::Primary) => does.trigger.held,
            _ => does.grip.held,
        } {
            panel.release(hand, pointer);
        }
        Some(hit.map_or(f32::INFINITY, |(_, distance)| distance))
    }

    /// The nearest thing that shows where a hand aims, or else what its press began on, past whose
    /// edge a drag goes on.
    fn hit(&self, hand: usize, aim: Ray3d) -> Option<((Target, Vec2), f32)> {
        let Laser { at, pressed, .. } = &self.panel.lasers[hand];
        let began = at.filter(|_| pressed.is_some()).map(|(on, _)| on);
        let hits = [Target::Panel, Target::Keyboard]
            .into_iter()
            .filter_map(|on| {
                if began.is_some_and(|began| began != on)
                    || (on == Target::Keyboard && !self.panel.typing)
                {
                    return None;
                }
                let surface = self.panel.surface(on);
                let (pixel, distance) =
                    hit(self.quads.get(surface.quad).ok()?, surface.pixels, aim)?;
                let shows = began.is_some() || self.showing.at(surface, pixel);
                shows.then_some(((on, pixel), distance))
            });
        hits.min_by(|(_, a), (_, b)| a.total_cmp(b))
    }
}

pub fn spawn(sizes: Res<PanelSizes>, mut surfaces: SurfaceSpawner) {
    let surface = surfaces.spawn("UI panel", PIXELS, MENU_SCALE, Vec2::ONE);
    let keyboard = keyboard::spawn(&mut surfaces);
    surfaces.commands.spawn_batch(LASERS);
    surfaces.commands.insert_resource(Panel {
        surface,
        open: false,
        page: false,
        sheet: false,
        pulled: false,
        size: sizes.menu,
        keyboard,
        typing: false,
        lasers: default(),
        hand: 1,
    });
}

/// Roots that are on the panel only at times.
type OnPanel = (
    With<UiRoot>,
    Without<PanelMenu>,
    Without<Keyboard>,
    Without<Toasts>,
);

/// Draws Places' pages on the panel instead of the window, and a sheet while it's open there.
pub fn take_roots(
    panel: Res<Panel>,
    roots: Query<(Entity, Has<UiTargetCamera>, Has<Pieces>, Has<Sheet>), OnPanel>,
    mut commands: Commands,
) {
    for (root, taken, own, sheet) in &roots {
        let take = !own || (sheet && panel.sheet);
        if take && !taken {
            commands
                .entity(root)
                .insert(UiTargetCamera(panel.surface.camera));
        } else if taken && !take {
            commands.entity(root).remove::<UiTargetCamera>();
        }
    }
}

/// Where what the mouse is on waits while the lasers have its place.
const WAITING: PointerId = PointerId::Custom(Uuid::from_u128(0x006d_6f75_7365));

/// Bevy only counts what the mouse is on as hovered, so while a laser is on something, Bevy looks at
/// what the lasers are on instead.
pub fn lend_mouse(panel: Res<Panel>, mut hovers: ResMut<HoverMap>) {
    if panel.lasers.iter().all(|laser| laser.at.is_none()) {
        return;
    }
    let mouse = hovers.remove(&PointerId::Mouse).unwrap_or_default();
    let lasers = LASERS.iter().filter_map(|laser| hovers.get(laser));
    let lasers = lasers.flat_map(|on| on.clone()).collect();
    hovers.extend([(WAITING, mouse), (PointerId::Mouse, lasers)]);
}

pub fn give_back_mouse(mut hovers: ResMut<HoverMap>) {
    if let Some(mouse) = hovers.remove(&WAITING) {
        hovers.insert(PointerId::Mouse, mouse);
    }
}

/// Gives the window back what the panel took.
pub fn give_back_roots(roots: Query<Entity, OnPanel>, mut commands: Commands) {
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
    if let Ok((mut camera, mut target, mut projection)) = cameras.get_mut(panel.surface.camera) {
        camera.is_active = panel.open;
        let behind = if panel.page { BACKGROUND } else { Color::NONE };
        camera.clear_color = ClearColorConfig::Custom(behind);
        let wanted = panel.surface.target();
        let scaled = matches!(&*target, RenderTarget::Image(old) if *old == wanted);
        if !scaled {
            *target = RenderTarget::Image(wanted);
            // Bevy doesn't look at a changed target until something else changes.
            projection.set_changed();
        }
    }
    if let Ok((mut visibility, mut transform)) = quads.get_mut(panel.surface.quad) {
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
            let to = Dir3::new(Vec3::new(x, 1.5 + y, -2.0) - origin).unwrap();
            hit(&quad, PIXELS, Ray3d::new(origin, to))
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
        assert!(hit(&quad, PIXELS, Ray3d::new(origin, Dir3::Z)).is_none());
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
        panel.surface.scale = 1.0;
        let camera = panel.surface.camera;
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
            |panel, pointer, middle| {
                panel.point(1, Some((Target::Panel, middle + Vec2::X * 15.0)), pointer)
            },
            |panel, pointer, _| panel.press(1, PointerButton::Primary, pointer),
            |panel, pointer, middle| {
                panel.point(1, Some((Target::Panel, middle + Vec2::X * 35.0)), pointer)
            },
            |panel, pointer, _| panel.release(1, pointer),
        ]);
        assert_eq!(clicked, [PointerButton::Primary]);
    }

    #[test]
    fn a_trigger_pulled_while_gripping_clicks_and_doesnt_right_click() {
        let clicked = clicks(&[
            |panel, pointer, middle| panel.point(1, Some((Target::Panel, middle)), pointer),
            |panel, pointer, _| panel.press(1, PointerButton::Secondary, pointer),
            |panel, pointer, _| panel.press(1, PointerButton::Primary, pointer),
            |panel, pointer, _| panel.release(1, pointer),
            |panel, pointer, _| panel.press(1, PointerButton::Primary, pointer),
            |panel, pointer, _| panel.release(1, pointer),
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
        let camera = app.world().resource::<Panel>().surface.camera;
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
                    panel.point(
                        1,
                        Some((Target::Panel, PIXELS.as_vec2() / 2.0)),
                        &mut pointer,
                    );
                    panel.press(1, PointerButton::Primary, &mut pointer);
                },
            )
            .unwrap();
        app.update();
        app.update();
        assert_eq!(app.world().resource::<Pressed>().0, [LASERS[1]]);
    }
}
