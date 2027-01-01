use std::f32::consts::{PI, TAU};

use bevy::asset::RenderAssetUsages;
use bevy::camera::{ImageRenderTarget, RenderTarget};
use bevy::ecs::system::SystemParam;
use bevy::mesh::PrimitiveTopology;
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::text::{FontWeight, LineHeight};

use ui::{ICONS, IconName};

use crate::faces::Face;
use crate::places::Spawned;
use crate::ready::{Compiling, QUIET};
use crate::theme::green_islands;

/// Draws `WorldText` and `PortalLabel` as flat signs in the world, and spawns each Place's `labels`.
pub struct LabelsPlugin;

impl Plugin for LabelsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SignFont>()
            .add_systems(
                Update,
                (
                    spawn_labels,
                    draw,
                    start_signs,
                    start_portal_labels,
                    show,
                    turn,
                    rest,
                )
                    .chain(),
            )
            .add_observer(clean_up);
    }
}

/// Text on a flat sign whose front faces +Z.
#[derive(Component)]
#[require(Transform, Visibility)]
pub struct WorldText {
    pub text: String,
    /// Line height, in metres.
    pub height: f32,
    pub color: Color,
    /// The panel behind the text; `None` for no panel.
    pub background: Option<Color>,
    pub two_sided: bool,
}

impl WorldText {
    /// The look the code-free labels use.
    pub fn sign(text: impl Into<String>, height: f32) -> Self {
        WorldText {
            text: text.into(),
            height,
            color: Color::WHITE,
            background: Some(Color::srgba(0.0, 0.0, 0.0, 0.8)),
            two_sided: true,
        }
    }
}

/// What floats above a Portal, with its lower edge at the entity. Its size depends only on the
/// name and the address.
#[derive(Component, Clone, Debug, PartialEq)]
pub struct PortalLabel {
    pub name: String,
    /// Close to the Portal, where it leads, on a second line.
    pub address: Option<String>,
    pub state: Face,
    pub two_sided: bool,
}

/// The circle that turns on the label of a Portal that loads.
#[derive(Component)]
struct Turning;

/// The full Fira Mono, since Bevy's bundled copy only has ASCII.
#[derive(Resource)]
struct SignFont(Handle<Font>);

impl FromWorld for SignFont {
    fn from_world(world: &mut World) -> Self {
        let font = Font::from_bytes(include_bytes!("../fonts/FiraMono-Regular.ttf").to_vec());
        SignFont(world.resource_mut::<Assets<Font>>().add(font))
    }
}

/// A mesh of a sign, which walking collision skips.
#[derive(Component)]
pub struct TextQuad;

const FONT_PX: f32 = 48.0;
const PADDING_PX: f32 = 8.0;
/// A line's height, relative to the font size.
const LINE_PER_FONT: f32 = 1.2;
/// How much brighter than white signs draw, so white text is still white after tonemapping.
const BRIGHTNESS: f32 = 3.0;
const MAX_TEXTURE_SIDE: f32 = 4096.0;

/// The height of the line with a Portal's name, in metres.
const NAME_HEIGHT: f32 = 0.25;
/// The parts of a Portal's label, as multiples of its font size.
const LABEL: f32 = 2.0;
const LABEL_WITH_ADDRESS: f32 = 2.84;
const BESIDE: f32 = 0.84;
const BESIDE_ICON: f32 = 0.4;
const BORDER: f32 = 0.06;
const ADDRESS: f32 = 0.5;
/// The turning circle's radius to the middle of its line, and the line's width, as multiples of the
/// icon's size. They match the other icons.
const CIRCLE: f32 = 9.0 / 24.0;
const CIRCLE_LINE: f32 = 2.0 / 24.0;
/// Turns per second.
const TURNING: f32 = 0.8;

/// Frames a new texture is drawn into before the sign shows it, since text first draws a frame
/// after its panel.
const FRAMES_BEFORE_SHOWING: u32 = 1;

/// The camera, UI and meshes drawing one sign into its texture.
#[derive(Component)]
struct Drawing {
    material: Handle<StandardMaterial>,
    camera: Entity,
    panel: Entity,
    text: Entity,
    /// How tall the text is in the world, in metres.
    text_height: f32,
    /// Whether the sign's lower edge is at its entity, and not its middle.
    stands: bool,
    /// The color of the turning circle in its icon's place, if what's being drawn has one.
    turns: Option<Color>,
    quads: Vec<Entity>,
    /// Texture pixels per layout pixel, below 1 only for text wider than the texture limit.
    scale: f32,
    /// Waiting for the UI layout to measure the text, which happens after the frame it changed.
    measuring: bool,
    /// A texture being drawn and the mesh sized for it, which the sign shows once it is ready.
    pending: Option<Pending>,
    /// Frames in a row the shown texture was drawn into with nothing compiling.
    quiet: u32,
}

struct Pending {
    image: Handle<Image>,
    size: Vec2,
    metres_per_px: f32,
    frames_left: u32,
}

/// What to draw on a sign for it to look like `color` once tonemapping has dulled it, the more the
/// brighter it is.
fn undulled([r, g, b]: [u8; 3]) -> Color {
    let dulled = Color::srgb_u8(r, g, b).to_linear();
    let [r, g, b] = [dulled.red, dulled.green, dulled.blue].map(|v| v / (1.0 - 0.8 * v));
    Color::linear_rgb(r / BRIGHTNESS, g / BRIGHTNESS, b / BRIGHTNESS)
}

fn target_texture(images: &mut Assets<Image>, width: u32, height: u32) -> Handle<Image> {
    images.add(Image::new_target_texture(
        width,
        height,
        TextureFormat::Bgra8UnormSrgb,
        None,
    ))
}

fn spawn_labels(mut commands: Commands, mut spawned: MessageReader<Spawned>) {
    for spawned in spawned.read() {
        for label in &spawned.manifest.labels {
            commands.entity(spawned.root).with_child((
                WorldText::sign(&label.text, label.height as f32),
                Transform::from_translation(Vec3::from_array(label.center.map(|v| v as f32)))
                    .with_rotation(Quat::from_rotation_y((label.yaw as f32).to_radians())),
            ));
        }
    }
}

/// What a sign draws, apart from its words.
struct Sign {
    node: Node,
    background: Color,
    border: Color,
    text_height: f32,
    stands: bool,
    turns: Option<Color>,
    two_sided: bool,
}

/// What's needed to draw signs.
#[derive(SystemParam)]
struct Signs<'w, 's> {
    commands: Commands<'w, 's>,
    images: ResMut<'w, Assets<Image>>,
    meshes: ResMut<'w, Assets<Mesh>>,
    materials: ResMut<'w, Assets<StandardMaterial>>,
    cameras: Query<'w, 's, &'static mut Camera>,
}

impl Signs<'_, '_> {
    /// Draws `sign` on `entity`, with `parts` in it, one of which is the `text` that
    /// `text_height` is about.
    fn start(
        &mut self,
        entity: Entity,
        drawing: Option<Mut<Drawing>>,
        sign: Sign,
        parts: &[Entity],
        text: Entity,
    ) {
        // Measured in a scratch texture, so a changed sign keeps showing its old text meanwhile.
        let target = RenderTarget::Image(target_texture(&mut self.images, 1, 1).into());
        let camera = match &drawing {
            Some(drawing) => {
                self.commands.entity(drawing.panel).despawn();
                self.commands.entity(drawing.camera).insert(target);
                self.cameras.get_mut(drawing.camera).unwrap().is_active = true;
                drawing.camera
            }
            None => {
                let camera = Camera {
                    order: -1,
                    clear_color: ClearColorConfig::Custom(Color::NONE),
                    ..default()
                };
                self.commands.spawn((Camera2d, camera, target)).id()
            }
        };
        let panel = (self.commands)
            .spawn((
                sign.node,
                BackgroundColor(sign.background),
                BorderColor::all(sign.border),
                UiTargetCamera(camera),
            ))
            .add_children(parts)
            .id();
        if let Some(mut drawing) = drawing {
            (drawing.panel, drawing.text, drawing.turns) = (panel, text, sign.turns);
            drawing.scale = 1.0;
            drawing.measuring = true;
            drawing.pending = None;
            return;
        }
        let material = self.materials.add(StandardMaterial {
            base_color: Color::linear_rgb(BRIGHTNESS, BRIGHTNESS, BRIGHTNESS),
            unlit: true,
            // The UI blends onto a transparent clear, which leaves premultiplied colour.
            alpha_mode: AlphaMode::Premultiplied,
            ..default()
        });
        let sides: &[Quat] = if sign.two_sided {
            // A back-facing copy, since one double-sided quad shows mirrored text from behind.
            &[Quat::IDENTITY, Quat::from_rotation_y(PI)]
        } else {
            &[Quat::IDENTITY]
        };
        let quads = (sides.iter())
            .map(|&rotation| {
                let quad = (
                    TextQuad,
                    Mesh3d(self.meshes.add(Rectangle::new(0.0, 0.0))),
                    MeshMaterial3d(material.clone()),
                    Transform::from_rotation(rotation),
                    ChildOf(entity),
                );
                self.commands.spawn(quad).id()
            })
            .collect();
        self.commands.entity(entity).insert(Drawing {
            material,
            camera,
            panel,
            text,
            text_height: sign.text_height,
            stands: sign.stands,
            turns: sign.turns,
            quads,
            scale: 1.0,
            measuring: true,
            pending: None,
            quiet: 0,
        });
    }
}

fn start_signs(
    mut changed: Query<(Entity, &WorldText, Option<&mut Drawing>), Changed<WorldText>>,
    mut signs: Signs,
    font: Res<SignFont>,
) {
    for (entity, world_text, drawing) in &mut changed {
        let text = (
            Text::new(world_text.text.clone()),
            TextColor(world_text.color),
            TextFont::from_font_size(FONT_PX).with_font(font.0.clone()),
            TextLayout::no_wrap(),
        );
        let text = signs.commands.spawn(text).id();
        let sign = Sign {
            node: Node {
                position_type: PositionType::Absolute,
                padding: UiRect::all(px(PADDING_PX)),
                ..default()
            },
            background: world_text.background.unwrap_or(Color::NONE),
            border: Color::NONE,
            text_height: world_text.height,
            stands: false,
            turns: None,
            two_sided: world_text.two_sided,
        };
        signs.start(entity, drawing, sign, &[text], text);
    }
}

fn start_portal_labels(
    mut changed: Query<(Entity, &PortalLabel, Option<&mut Drawing>), Changed<PortalLabel>>,
    mut signs: Signs,
) {
    if changed.is_empty() {
        return;
    }
    let theme = green_islands();
    for (entity, label, drawing) in &mut changed {
        let close = label.address.is_some();
        let (icon, color) = match label.state {
            Face::Open => (Some(IconName::Portal), theme.accent),
            Face::Far => (Some(IconName::PortalFar), theme.muted),
            Face::Failed => (Some(IconName::TriangleAlert), theme.danger),
            Face::Loading => (None, theme.accent),
        };
        let on_accent = theme.button_text.unwrap_or(theme.background);
        let (words, color, background, height) = match close {
            true => (on_accent, on_accent, theme.accent, LABEL_WITH_ADDRESS),
            false => (theme.foreground, color, theme.surface, LABEL),
        };
        let text = |text: String, font, size, weight, line, color| {
            (
                Text::new(text),
                TextColor(undulled(color)),
                TextFont {
                    font,
                    weight,
                    ..TextFont::from_font_size(size)
                },
                LineHeight::RelativeToFont(line),
                TextLayout::no_wrap(),
            )
        };
        let glyph = icon.map(IconName::glyph).map(String::from);
        let icon = (signs.commands)
            .spawn((
                text(
                    glyph.unwrap_or_default(),
                    FontSource::family(ICONS),
                    FONT_PX,
                    FontWeight::NORMAL,
                    1.0,
                    color,
                ),
                Node {
                    width: px(FONT_PX),
                    height: px(FONT_PX),
                    flex_shrink: 0.0,
                    ..default()
                },
            ))
            .id();
        let font = theme.font(ui::Font::Text);
        let name = text(
            label.name.clone(),
            font,
            FONT_PX,
            FontWeight::BOLD,
            LINE_PER_FONT,
            words,
        );
        let name = signs.commands.spawn(name).id();
        let lines = (signs.commands)
            .spawn(Node {
                flex_direction: FlexDirection::Column,
                ..default()
            })
            .add_child(name)
            .id();
        if let Some(address) = &label.address {
            let font = theme.font(ui::Font::Mono);
            let size = FONT_PX * ADDRESS;
            let address = text(
                address.clone(),
                font,
                size,
                FontWeight::NORMAL,
                LINE_PER_FONT,
                words,
            );
            signs.commands.entity(lines).with_child(address);
        }
        let sign = Sign {
            node: Node {
                position_type: PositionType::Absolute,
                align_items: AlignItems::Center,
                height: px(FONT_PX * height),
                padding: UiRect::horizontal(px(FONT_PX * BESIDE)),
                column_gap: px(FONT_PX * BESIDE_ICON),
                border: UiRect::all(px(FONT_PX * BORDER)),
                border_radius: BorderRadius::all(px(FONT_PX * LABEL / 2.0)),
                ..default()
            },
            background: undulled(background),
            border: undulled(theme.line),
            text_height: NAME_HEIGHT,
            stands: true,
            turns: (label.state == Face::Loading).then(|| undulled(color)),
            two_sided: label.two_sided,
        };
        signs.start(entity, drawing, sign, &[icon, lines], name);
    }
}

fn draw(
    mut commands: Commands,
    mut drawings: Query<&mut Drawing>,
    nodes: Query<&ComputedNode>,
    mut images: ResMut<Assets<Image>>,
) {
    for mut drawing in &mut drawings {
        if !drawing.measuring {
            continue;
        }
        let (Ok(panel), Ok(text)) = (nodes.get(drawing.panel), nodes.get(drawing.text)) else {
            continue;
        };
        if text.size.y == 0.0 {
            continue;
        }
        let panel_size = panel.size / drawing.scale;
        let metres_per_px = drawing.text_height / (text.size.y / drawing.scale);
        let scale = (MAX_TEXTURE_SIDE / panel_size.max_element()).min(1.0);
        let pixels = (panel_size * scale).ceil().as_uvec2();
        // A new image rather than a resized one, which the material keeps sampling empty.
        let image = target_texture(&mut images, pixels.x, pixels.y);
        commands
            .entity(drawing.camera)
            .insert(RenderTarget::Image(ImageRenderTarget {
                handle: image.clone(),
                scale_factor: scale,
            }));
        drawing.pending = Some(Pending {
            image,
            size: pixels.as_vec2() / scale * metres_per_px,
            metres_per_px,
            frames_left: FRAMES_BEFORE_SHOWING,
        });
        drawing.scale = scale;
        drawing.measuring = false;
    }
}

/// Puts a drawn texture on the sign, and its turning circle, and makes the sign its size. Until
/// then it shows the last ones, or nothing.
fn show(
    mut commands: Commands,
    mut drawings: Query<&mut Drawing>,
    mut quads: Query<&mut Transform, With<TextQuad>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    for mut drawing in &mut drawings {
        let Some(pending) = &mut drawing.pending else {
            continue;
        };
        if pending.frames_left > 0 {
            pending.frames_left -= 1;
            continue;
        }
        let Pending {
            image,
            size,
            metres_per_px,
            ..
        } = drawing.pending.take().unwrap();
        materials
            .get_mut(&drawing.material)
            .unwrap()
            .base_color_texture = Some(image);
        let mesh = meshes.add(Rectangle::from_size(size));
        for &quad in &drawing.quads {
            (commands.entity(quad))
                .insert(Mesh3d(mesh.clone()))
                .despawn_children();
            if drawing.stands
                && let Ok(mut at) = quads.get_mut(quad)
            {
                at.translation.y = size.y / 2.0;
            }
            if let Some(color) = drawing.turns {
                let icon = FONT_PX * metres_per_px;
                let x = icon * (BORDER + BESIDE + 0.5) - size.x / 2.0;
                let color = color.to_linear() * BRIGHTNESS;
                commands.entity(quad).with_child((
                    Turning,
                    TextQuad,
                    Mesh3d(meshes.add(circle(icon))),
                    MeshMaterial3d(materials.add(StandardMaterial {
                        base_color: color.into(),
                        unlit: true,
                        ..default()
                    })),
                    Transform::from_xyz(x, 0.0, 0.002),
                ));
            }
        }
    }
}

/// Three quarters of a circle, with round ends, for an icon `size` metres wide.
fn circle(size: f32) -> Mesh {
    const STEPS: u32 = 48;
    let half_line = CIRCLE_LINE / 2.0;
    let point = |angle: f32, r: f32| Vec2::from_angle(angle) * r;
    let arc = |middle: Vec2, from: f32, to: f32, inner: f32, outer: f32, steps: u32| {
        let at = move |i: u32| from + (to - from) * i as f32 / steps as f32;
        (0..steps).flat_map(move |i| {
            let [a, b] = [at(i), at(i + 1)];
            [
                point(a, inner),
                point(a, outer),
                point(b, outer),
                point(a, inner),
                point(b, outer),
                point(b, inner),
            ]
            .map(|p| middle + p)
        })
    };
    let end = TAU * 0.75;
    let points: Vec<Vec3> = arc(
        Vec2::ZERO,
        0.0,
        end,
        CIRCLE - half_line,
        CIRCLE + half_line,
        STEPS,
    )
    .chain(arc(point(0.0, CIRCLE), -PI, 0.0, 0.0, half_line, 8))
    .chain(arc(point(end, CIRCLE), end, end + PI, 0.0, half_line, 8))
    .map(|p| (p * size).extend(0.0))
    .collect();
    let normals = vec![Vec3::Z; points.len()];
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, points)
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
}

fn turn(time: Res<Time>, mut circles: Query<&mut Transform, With<Turning>>) {
    for mut circle in &mut circles {
        circle.rotation = Quat::from_rotation_z(-time.elapsed_secs_wrapped() * TURNING * TAU);
    }
}

/// Turns off the cameras of finished signs, since each costs time every frame. Bevy leaves out
/// text whose shaders or glyphs aren't ready, so one turned off sooner could leave its sign blank.
fn rest(
    mut drawings: Query<&mut Drawing>,
    mut cameras: Query<&mut Camera>,
    compiling: Res<Compiling>,
) {
    for mut drawing in &mut drawings {
        let mut camera = cameras.get_mut(drawing.camera).unwrap();
        if !camera.is_active {
            continue;
        }
        if drawing.measuring || drawing.pending.is_some() || compiling.any() {
            drawing.quiet = 0;
            continue;
        }
        drawing.quiet += 1;
        if drawing.quiet > QUIET {
            camera.is_active = false;
        }
    }
}

/// The camera and UI aren't in the sign's hierarchy, so they go when it does.
fn clean_up(remove: On<Remove<Drawing>>, drawings: Query<&Drawing>, mut commands: Commands) {
    let drawing = drawings.get(remove.entity).unwrap();
    commands.entity(drawing.camera).despawn();
    commands.entity(drawing.panel).despawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Font>()
            .init_asset::<Image>()
            .init_asset::<Mesh>()
            .init_asset::<StandardMaterial>()
            .init_resource::<Compiling>()
            .add_message::<Spawned>()
            .add_plugins(LabelsPlugin);
        app
    }

    #[test]
    fn a_loading_portals_label_has_a_turning_circle_on_each_side_until_it_opens() {
        let mut app = app();
        let label = PortalLabel {
            name: "Meadow".into(),
            address: None,
            state: Face::Far,
            two_sided: true,
        };
        let entity = app.world_mut().spawn(label.clone()).id();
        for (state, address, circles) in [
            (Face::Far, None, 0),
            (Face::Loading, None, 2),
            (Face::Loading, Some("example.com/meadow"), 2),
            (Face::Open, Some("example.com/meadow"), 0),
            (Face::Failed, None, 0),
        ] {
            app.world_mut().entity_mut(entity).insert(PortalLabel {
                state,
                address: address.map(Into::into),
                ..label.clone()
            });
            app.update();
            measure(&mut app, entity);
            (0..3).for_each(|_| app.update());
            let mut turning = app.world_mut().query::<&Turning>();
            assert_eq!(turning.iter(app.world()).count(), circles, "{state:?}");
        }
    }

    /// Gives what a sign draws the sizes the UI layout would.
    fn measure(app: &mut App, sign: Entity) {
        let drawing = app.world().get::<Drawing>(sign).unwrap();
        for node in [drawing.panel, drawing.text] {
            app.world_mut().entity_mut(node).insert(ComputedNode {
                size: Vec2::new(100.0, 50.0),
                ..default()
            });
        }
    }

    #[test]
    fn a_sign_is_only_drawn_until_it_shows_its_text() {
        let mut app = app();
        let sign = app.world_mut().spawn(WorldText::sign("Meadow", 0.1)).id();
        app.update();
        let camera = app.world().get::<Drawing>(sign).unwrap().camera;
        let drawn = |app: &App| app.world().get::<Camera>(camera).unwrap().is_active;
        let settle = |app: &mut App| {
            measure(app, sign);
            (0..20).for_each(|_| app.update());
        };
        assert!(drawn(&app));
        settle(&mut app);
        assert!(!drawn(&app));

        app.world_mut().get_mut::<WorldText>(sign).unwrap().text = "Home".into();
        app.update();
        assert!(drawn(&app));
        settle(&mut app);
        assert!(!drawn(&app));
    }
}
