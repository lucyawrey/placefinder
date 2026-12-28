use bevy::camera::{ImageRenderTarget, RenderTarget};
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;

use crate::places::Spawned;
use crate::ready::{Compiling, QUIET};

/// Draws `WorldText` as flat signs in the world, and spawns each Place's `labels`.
pub struct LabelsPlugin;

impl Plugin for LabelsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SignFont>()
            .add_systems(
                Update,
                (spawn_labels, draw, start_drawing, show, rest).chain(),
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

/// The full Fira Mono, since Bevy's bundled copy only has ASCII.
#[derive(Resource)]
struct SignFont(Handle<Font>);

impl FromWorld for SignFont {
    fn from_world(world: &mut World) -> Self {
        let font = Font::from_bytes(include_bytes!("../fonts/FiraMono-Regular.ttf").to_vec());
        SignFont(world.resource_mut::<Assets<Font>>().add(font))
    }
}

/// A mesh showing a `WorldText`, which walking collision skips.
#[derive(Component)]
pub struct TextQuad;

const FONT_PX: f32 = 48.0;
const PADDING_PX: f32 = 8.0;
/// Bevy's default line height, relative to the font size.
const LINE_PER_FONT: f32 = 1.2;
/// How much brighter than white signs draw, so white text is still white after tonemapping.
const BRIGHTNESS: f32 = 3.0;
const MAX_TEXTURE_SIDE: f32 = 4096.0;

/// A sign's full height for a given line height, panel padding included.
pub fn sign_height(line_height: f32) -> f32 {
    line_height * (FONT_PX * LINE_PER_FONT + 2.0 * PADDING_PX) / (FONT_PX * LINE_PER_FONT)
}

/// Frames a new texture is drawn into before the sign shows it, since text first draws a frame
/// after its panel.
const FRAMES_BEFORE_SHOWING: u32 = 1;

/// The camera, UI and meshes drawing one `WorldText` into its texture.
#[derive(Component)]
struct Drawing {
    material: Handle<StandardMaterial>,
    camera: Entity,
    panel: Entity,
    text: Entity,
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
    mesh: Handle<Mesh>,
    frames_left: u32,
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

fn start_drawing(
    mut commands: Commands,
    mut changed: Query<(Entity, &WorldText, Option<&mut Drawing>), Changed<WorldText>>,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut cameras: Query<&mut Camera>,
    font: Res<SignFont>,
) {
    for (entity, world_text, drawing) in &mut changed {
        let background = BackgroundColor(world_text.background.unwrap_or(Color::NONE));
        let text = (
            Text::new(world_text.text.clone()),
            TextColor(world_text.color),
        );
        // Measured in a scratch texture, so a changed sign keeps showing its old text meanwhile.
        let image = target_texture(&mut images, 1, 1);
        if let Some(mut drawing) = drawing {
            commands.entity(drawing.panel).insert(background);
            commands.entity(drawing.text).insert(text);
            commands
                .entity(drawing.camera)
                .insert(RenderTarget::Image(image.into()));
            cameras.get_mut(drawing.camera).unwrap().is_active = true;
            drawing.scale = 1.0;
            drawing.measuring = true;
            drawing.pending = None;
            continue;
        }
        let camera = commands
            .spawn((
                Camera2d,
                Camera {
                    order: -1,
                    clear_color: ClearColorConfig::Custom(Color::NONE),
                    ..default()
                },
                RenderTarget::Image(image.into()),
            ))
            .id();
        let text = commands
            .spawn((
                text,
                TextFont::from_font_size(FONT_PX).with_font(font.0.clone()),
                TextLayout::no_wrap(),
            ))
            .id();
        let panel = commands
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    padding: UiRect::all(px(PADDING_PX)),
                    ..default()
                },
                background,
                UiTargetCamera(camera),
            ))
            .add_child(text)
            .id();
        let material = materials.add(StandardMaterial {
            base_color: Color::linear_rgb(BRIGHTNESS, BRIGHTNESS, BRIGHTNESS),
            unlit: true,
            // The UI blends onto a transparent clear, which leaves premultiplied colour.
            alpha_mode: AlphaMode::Premultiplied,
            ..default()
        });
        let sides: &[Quat] = if world_text.two_sided {
            // A back-facing copy, since one double-sided quad shows mirrored text from behind.
            &[Quat::IDENTITY, Quat::from_rotation_y(std::f32::consts::PI)]
        } else {
            &[Quat::IDENTITY]
        };
        let quads = sides
            .iter()
            .map(|&rotation| {
                commands
                    .spawn((
                        TextQuad,
                        Mesh3d(meshes.add(Rectangle::new(0.0, 0.0))),
                        MeshMaterial3d(material.clone()),
                        Transform::from_rotation(rotation),
                        ChildOf(entity),
                    ))
                    .id()
            })
            .collect();
        commands.entity(entity).insert(Drawing {
            material,
            camera,
            panel,
            text,
            quads,
            scale: 1.0,
            measuring: true,
            pending: None,
            quiet: 0,
        });
    }
}

fn draw(
    mut commands: Commands,
    mut drawings: Query<(&WorldText, &mut Drawing)>,
    nodes: Query<&ComputedNode>,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
) {
    for (world_text, mut drawing) in &mut drawings {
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
        let metres_per_px = world_text.height / (text.size.y / drawing.scale);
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
        let mesh = meshes.add(Rectangle::from_size(
            pixels.as_vec2() / scale * metres_per_px,
        ));
        drawing.pending = Some(Pending {
            image,
            mesh,
            frames_left: FRAMES_BEFORE_SHOWING,
        });
        drawing.scale = scale;
        drawing.measuring = false;
    }
}

/// Puts a drawn texture and its mesh on the sign, which until then shows the last ones, or
/// nothing.
fn show(
    mut commands: Commands,
    mut drawings: Query<&mut Drawing>,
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
        let Pending { image, mesh, .. } = drawing.pending.take().unwrap();
        materials
            .get_mut(&drawing.material)
            .unwrap()
            .base_color_texture = Some(image);
        for &quad in &drawing.quads {
            commands.entity(quad).insert(Mesh3d(mesh.clone()));
        }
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

    #[test]
    fn a_sign_is_only_drawn_until_it_shows_its_text() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Font>()
            .init_asset::<Image>()
            .init_asset::<Mesh>()
            .init_asset::<StandardMaterial>()
            .init_resource::<Compiling>()
            .add_message::<Spawned>()
            .add_plugins(LabelsPlugin);
        let sign = app.world_mut().spawn(WorldText::sign("Meadow", 0.1)).id();
        app.update();
        let drawing = app.world().get::<Drawing>(sign).unwrap();
        let (camera, nodes) = (drawing.camera, [drawing.panel, drawing.text]);
        for node in nodes {
            // As the UI layout would measure them.
            app.world_mut().entity_mut(node).insert(ComputedNode {
                size: Vec2::new(100.0, 50.0),
                ..default()
            });
        }
        let drawn = |app: &App| app.world().get::<Camera>(camera).unwrap().is_active;
        let settle = |app: &mut App| (0..20).for_each(|_| app.update());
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
