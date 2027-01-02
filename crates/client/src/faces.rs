use bevy::asset::embedded_asset;
use bevy::prelude::*;
use bevy::render::render_resource::{AsBindGroup, RenderPipelineDescriptor};
use bevy::shader::ShaderRef;

/// Draws what shows on a Portal that doesn't show its destination.
pub struct FacesPlugin;

impl Plugin for FacesPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "portal_face.wesl");
        app.add_plugins((
            MaterialPlugin::<FaceMaterial>::default(),
            UiMaterialPlugin::<FaceNode>::default(),
        ));
    }
}

const SHADER: &str = "embedded://placefinder/portal_face.wesl";

/// The shader knows these by their order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Face {
    /// Too far away to load.
    Far,
    Loading,
    Failed,
    /// Leads somewhere that never shows through it.
    Open,
}

fn shown(face: Face, size: Vec2) -> Vec3 {
    Vec3::new(face as u32 as f32, size.x, size.y)
}

/// A face in the world.
#[derive(Asset, AsBindGroup, TypePath, Clone)]
#[uniform(0, Vec3)]
pub struct FaceMaterial {
    pub face: Face,
    pub size: Vec2,
}

impl From<&FaceMaterial> for Vec3 {
    fn from(material: &FaceMaterial) -> Vec3 {
        shown(material.face, material.size)
    }
}

impl Material for FaceMaterial {
    fn fragment_shader() -> ShaderRef {
        SHADER.into()
    }
}

/// A face on the screen.
#[derive(Asset, AsBindGroup, TypePath, Clone)]
pub struct FaceNode {
    #[uniform(0)]
    shown: Vec3,
}

impl FaceNode {
    /// As a Portal of this size in metres, which fills the node.
    pub fn new(face: Face, size: Vec2) -> FaceNode {
        FaceNode {
            shown: shown(face, size),
        }
    }
}

impl UiMaterial for FaceNode {
    fn fragment_shader() -> ShaderRef {
        SHADER.into()
    }

    fn specialize(descriptor: &mut RenderPipelineDescriptor, _: UiMaterialKey<Self>) {
        let fragment = descriptor.fragment.as_mut().expect("it has a shader");
        fragment.shader_defs.push("UI".into());
    }
}
