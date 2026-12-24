use bevy::asset::RenderAssetUsages;
use bevy::camera::{Camera3dDepthLoadOp, Hdr};
use bevy::light::atmosphere::ScatteringMedium;
use bevy::light::{
    Atmosphere, AtmosphereEnvironmentMapLight, EnvironmentMapLight, GeneratedEnvironmentMapLight,
    Skybox,
};
use bevy::pbr::{AtmosphereSettings, ScreenSpaceTransmission};
use bevy::prelude::*;
use bevy::render::render_resource::{
    Extent3d, TextureDimension, TextureFormat, TextureUsages, TextureViewDescriptor,
    TextureViewDimension,
};
use place::Sky;

use crate::loading::Loading;
use crate::places::Status;
use crate::views::Viewer;

/// The skies a Place's manifest can pick.
pub struct SkyPlugin;

impl Plugin for SkyPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<AtmosphereLight>()
            .add_systems(Startup, setup)
            .add_systems(
                PostUpdate,
                (
                    show_viewers,
                    make_atmosphere_light,
                    make_gradient_light,
                    light_cameras,
                )
                    .chain(),
            );
    }
}

#[derive(Resource)]
pub struct Gradient(Handle<Image>);

/// The sky a camera shows, and is lit by.
#[derive(Component, Clone, Copy, PartialEq)]
struct Shows(Sky);

/// Makes the gradient's light for every camera that shows it.
#[derive(Component)]
struct GradientLight;

/// The atmosphere's light, made once for every camera that shows it. Bevy's own way, one per
/// camera, filters each of them every frame, which costs more than drawing the views.
#[derive(Resource, Default)]
struct AtmosphereLight {
    maker: Option<Entity>,
    /// Frames since the maker got its images.
    age: u32,
    light: Option<EnvironmentMapLight>,
}

/// Frames until a new maker's images hold the sky: they're uploaded, drawn, then filtered.
const FILTERED: u32 = 5;

const SIZE: u32 = 64;
/// In cd/m², picked by eye at the camera's default exposure.
const BRIGHTNESS: f32 = 500.0;

fn setup(
    mut commands: Commands,
    mut media: ResMut<Assets<ScatteringMedium>>,
    mut images: ResMut<Assets<Image>>,
) {
    commands.spawn(Atmosphere::earth(
        media.add(ScatteringMedium::earth(256, 256)),
    ));
    commands.insert_resource(Gradient(images.add(gradient())));
    commands.spawn(GradientLight);
}

/// A camera that can show any sky. The atmosphere samples depth, and Bevy adds that usage itself
/// only to cameras it sees change after the atmosphere is extracted, which misses some cameras with
/// `--vr`. Always `Hdr`, since a Portal's view can only draw into its viewer's frame when both are.
///
/// Bevy compiles a material's shaders again for cameras that differ in these settings or in their
/// kind of `Projection`. A Portal's view and its viewer must match, or the Place vanishes for a
/// moment on arrival, so viewers use `Projection::Custom` as the views have to.
pub fn camera(depth_load_op: Camera3dDepthLoadOp) -> impl Bundle {
    (
        Camera3d {
            depth_load_op,
            depth_texture_usages: (TextureUsages::RENDER_ATTACHMENT
                | TextureUsages::TEXTURE_BINDING)
                .into(),
        },
        Hdr,
        ScreenSpaceTransmission::default(),
    )
}

/// Shows `sky` behind the camera's view and lights the scene with it.
pub fn show(camera: &mut EntityCommands, sky: Sky, gradient: &Gradient) {
    camera
        .remove::<(AtmosphereSettings, Skybox)>()
        .insert(Shows(sky));
    match sky {
        Sky::Atmosphere => {
            camera.insert(AtmosphereSettings::default());
        }
        Sky::Gradient => {
            camera.insert(Skybox {
                image: Some(gradient.0.clone()),
                brightness: BRIGHTNESS,
                ..default()
            });
        }
        Sky::None => {}
    }
}

/// Shows viewers the sky of the last Place with a scene, and none behind the loading screen.
fn show_viewers(
    status: Res<Status>,
    loading: Res<Loading>,
    viewers: Query<(Entity, Option<&Shows>), With<Viewer>>,
    gradient: Res<Gradient>,
    mut scene: Local<Option<Sky>>,
    mut commands: Commands,
) {
    if let Some(current) = &status.current
        && current.manifest.scene.is_some()
    {
        *scene = Some(current.manifest.sky);
    }
    let Some(sky) = (if loading.0 { Some(Sky::None) } else { *scene }) else {
        return;
    };
    for (viewer, shows) in &viewers {
        if shows != Some(&Shows(sky)) {
            show(&mut commands.entity(viewer), sky, &gradient);
        }
    }
}

/// Bevy ties a maker to the textures of one of the cameras showing the atmosphere, for good, so
/// it's replaced whenever one of them goes. The last light stays until the new one is ready.
fn make_atmosphere_light(
    mut atmosphere: ResMut<AtmosphereLight>,
    mut gone: RemovedComponents<AtmosphereSettings>,
    cameras: Query<(), With<AtmosphereSettings>>,
    lights: Query<&EnvironmentMapLight>,
    mut commands: Commands,
) {
    if (gone.read().count() > 0 || cameras.is_empty())
        && let Some(maker) = atmosphere.maker.take()
    {
        commands.entity(maker).despawn();
    }
    if cameras.is_empty() {
        return;
    }
    let Some(maker) = atmosphere.maker else {
        atmosphere.age = 0;
        atmosphere.maker = Some(
            commands
                .spawn(AtmosphereEnvironmentMapLight::default())
                .id(),
        );
        return;
    };
    if let Ok(light) = lights.get(maker)
        && atmosphere.age <= FILTERED
    {
        atmosphere.age += 1;
        if atmosphere.light.is_none() || atmosphere.age > FILTERED {
            atmosphere.light = Some(light.clone());
        }
    }
}

/// The gradient's light only needs making while a camera shows it, and keeps after.
fn make_gradient_light(
    maker: Single<(Entity, Has<GeneratedEnvironmentMapLight>), With<GradientLight>>,
    cameras: Query<&Shows>,
    gradient: Res<Gradient>,
    mut commands: Commands,
) {
    let (maker, making) = *maker;
    let shown = cameras.iter().any(|shows| shows.0 == Sky::Gradient);
    if shown && !making {
        commands.entity(maker).insert(GeneratedEnvironmentMapLight {
            environment_map: gradient.0.clone(),
            intensity: BRIGHTNESS,
            ..default()
        });
    } else if making && !shown {
        commands
            .entity(maker)
            .remove::<GeneratedEnvironmentMapLight>();
    }
}

fn light_cameras(
    atmosphere: Res<AtmosphereLight>,
    gradient: Single<Option<&EnvironmentMapLight>, With<GradientLight>>,
    cameras: Query<(Entity, &Shows, Option<&EnvironmentMapLight>)>,
    mut commands: Commands,
) {
    for (camera, Shows(sky), lit) in &cameras {
        let light = match sky {
            Sky::Atmosphere => atmosphere.light.as_ref(),
            Sky::Gradient => *gradient,
            Sky::None => None,
        };
        if light.map(|l| &l.diffuse_map) == lit.map(|l| &l.diffuse_map) {
            continue;
        }
        match light {
            Some(light) => commands.entity(camera).insert(light.clone()),
            None => commands.entity(camera).remove::<EnvironmentMapLight>(),
        };
    }
}

/// A cubemap that fades from blue overhead to pale at the horizon and below, with no ground.
fn gradient() -> Image {
    let zenith = Vec3::new(0.25, 0.45, 0.8);
    let horizon = Vec3::new(0.75, 0.85, 0.95);
    let nadir = Vec3::new(0.6, 0.65, 0.7);
    let mut data = Vec::with_capacity((SIZE * SIZE * 6 * 4) as usize);
    // Faces in order +X, -X, +Y, -Y, +Z, -Z; on the side faces, up is the top row.
    for face in 0..6 {
        for row in 0..SIZE {
            let v = (row as f32 + 0.5) / SIZE as f32 * 2.0 - 1.0;
            for column in 0..SIZE {
                let u = (column as f32 + 0.5) / SIZE as f32 * 2.0 - 1.0;
                let up = match face {
                    2 => Vec3::new(u, 1.0, v),
                    3 => Vec3::new(u, -1.0, -v),
                    _ => Vec3::new(1.0, -v, u),
                }
                .normalize()
                .y;
                let color = if up >= 0.0 {
                    horizon.lerp(zenith, up.sqrt())
                } else {
                    horizon.lerp(nadir, (-up).sqrt())
                };
                let color = Color::linear_rgb(color.x, color.y, color.z).to_srgba();
                data.extend(color.to_u8_array());
            }
        }
    }
    let mut image = Image::new(
        Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: 6,
        },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.texture_view_descriptor = Some(TextureViewDescriptor {
        dimension: Some(TextureViewDimension::Cube),
        ..default()
    });
    image
}
