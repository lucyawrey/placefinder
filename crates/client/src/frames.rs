use std::sync::Arc;

use bevy::prelude::*;

use crate::player::{Collision, Solids};
use crate::portals::Portal;
use crate::theme::green_islands;

/// How far a frame reaches past its Portal's opening, in metres.
pub const WIDTH: f32 = 0.045;
const DEPTH: f32 = 0.07;
/// How much of the front the line along the outer edge covers, in metres.
const LINE: f32 = 0.008;
/// How far the line stands out from the rest, in metres.
const RAISED: f32 = 0.002;

/// A mesh of a Portal's frame. Walking collision gets the frame from `add_frames` instead.
#[derive(Component)]
pub struct FrameMesh;

/// On a Place's root: its collision world without frames, and the Portals whose frames its
/// `Solids` have.
#[derive(Component)]
pub struct Unframed {
    pub world: Arc<motor::World>,
    pub framed: Vec<Entity>,
}

/// The middle and half the size of each post and the top, around an opening `half_size` large,
/// from `inner` to `outer` metres outside it.
fn bars(half_size: Vec2, inner: f32, outer: f32, depth: f32) -> [(Vec3, Vec3); 3] {
    let (width, middle) = (outer - inner, (inner + outer) / 2.0);
    let post = Vec3::new(width, half_size.y * 2.0 + outer, depth) / 2.0;
    let top = Vec3::new((half_size.x + inner) * 2.0, width, depth) / 2.0;
    let x = half_size.x + middle;
    [
        (Vec3::new(-x, outer / 2.0, 0.0), post),
        (Vec3::new(x, outer / 2.0, 0.0), post),
        (Vec3::new(0.0, half_size.y + middle, 0.0), top),
    ]
}

/// The meshes of a frame around an opening, each with its material.
pub fn meshes(half_size: Vec2) -> [(Mesh, StandardMaterial); 2] {
    let theme = green_islands();
    let part = |bars: [(Vec3, Vec3); 3], [r, g, b]: [u8; 3]| {
        let [mut mesh, right, top] = bars.map(|(at, half)| {
            Cuboid::from_size(half * 2.0)
                .mesh()
                .build()
                .translated_by(at)
        });
        for bar in [right, top] {
            mesh.merge(&bar).expect("all have the same attributes");
        }
        let material = StandardMaterial {
            base_color: Color::srgb_u8(r, g, b),
            perceptual_roughness: 0.6,
            ..default()
        };
        (mesh, material)
    };
    let line = bars(
        half_size,
        WIDTH - LINE,
        WIDTH + RAISED / 2.0,
        DEPTH + RAISED * 2.0,
    );
    [
        part(bars(half_size, 0.0, WIDTH, DEPTH), theme.surface),
        part(line, theme.line),
    ]
}

/// Keeps the frames of each Place's Portals in the collision world that walking and teleporting
/// use.
pub fn add_frames(
    mut places: Query<(Entity, &mut Solids, &mut Unframed)>,
    portals: Query<(Entity, &Portal, &Transform, &ChildOf)>,
    mut collision: ResMut<Collision>,
) {
    for (root, mut solids, mut unframed) in &mut places {
        let here = || (portals.iter()).filter(|(_, p, _, parent)| p.framed && parent.0 == root);
        let framed: Vec<Entity> = here().map(|(entity, ..)| entity).collect();
        if framed == unframed.framed {
            continue;
        }
        let boxes = here().flat_map(|(_, portal, at, _)| {
            bars(portal.half_size, 0.0, WIDTH, DEPTH)
                .map(|(middle, half)| (at.transform_point(middle), at.rotation, half))
        });
        let world = Arc::new(unframed.world.with_boxes(boxes));
        if matches!(&*collision, Collision::Built(now) if Arc::ptr_eq(now, &solids.0)) {
            *collision = Collision::Built(world.clone());
        }
        solids.0 = world;
        unframed.framed = framed;
    }
}
