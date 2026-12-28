use bevy::camera::visibility::RenderLayers;
use bevy::prelude::*;
use bevy::transform::helper::TransformHelper;

use crate::player::Eye;
use crate::portals::{self, Portal};
use crate::views::{self, View};

/// Shows what the player reaches through an open Portal with on its other side, while they stay
/// on theirs.
pub struct ReachPlugin;

impl Plugin for ReachPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, reach.after(views::update_views));
    }
}

/// A mesh that shows on both sides of an open Portal it's reached through.
#[derive(Component)]
pub struct Reaches;

/// The same mesh where a Portal carries it to. That Portal's view leaves out the part that isn't
/// through yet, and the opening hides the part of the mesh itself that is.
#[derive(Component, Clone, Copy, PartialEq)]
struct Carried {
    mesh: Entity,
    portal: Entity,
    layer: usize,
}

/// How near an opening a mesh's centre is when part of it could be through, in metres.
const NEAR: f32 = 0.3;

/// Whether something at `at` could be partly or wholly through the opening, for a player whose
/// head is at `head`. Reaching around the Portal's edge isn't reaching through it.
fn through(portal: &Portal, stands: &Transform, head: Vec3, at: Vec3) -> bool {
    if portals::side(stands, head) == portals::side(stands, at) {
        portal.distance(stands, at) < NEAR
    } else {
        portal.cuts(stands, head, at)
    }
}

fn reach(
    helper: TransformHelper,
    head: Single<Entity, With<Eye>>,
    views: Query<&View>,
    portals: Query<(&Portal, &Transform)>,
    meshes: Query<
        (
            Entity,
            &Mesh3d,
            &MeshMaterial3d<StandardMaterial>,
            &InheritedVisibility,
        ),
        With<Reaches>,
    >,
    carried: Query<(Entity, &Carried)>,
    mut commands: Commands,
) {
    let Ok(head) = helper.compute_global_transform(*head) else {
        return;
    };
    let mut wanted: Vec<(Carried, Transform)> = Vec::new();
    for (mesh, .., visible) in &meshes {
        let Ok(at) = helper.compute_global_transform(mesh) else {
            continue;
        };
        for view in &views {
            let new = Carried {
                mesh,
                portal: view.portal,
                layer: view.layer,
            };
            // Each viewer has its own view of the same Portal.
            if visible.get()
                && !wanted.iter().any(|(old, _)| *old == new)
                && let Ok((portal, stands)) = portals.get(view.portal)
                && through(portal, stands, head.translation(), at.translation())
            {
                let there = GlobalTransform::from(view.exit.through * at.affine());
                wanted.push((new, there.compute_transform()));
            }
        }
    }
    for (entity, old) in &carried {
        match wanted.iter().position(|(new, _)| new == old) {
            Some(index) => _ = commands.entity(entity).insert(wanted.swap_remove(index).1),
            None => commands.entity(entity).despawn(),
        }
    }
    for (new, transform) in wanted {
        let (_, mesh, material, _) = meshes.get(new.mesh).unwrap();
        commands.spawn((
            new,
            mesh.clone(),
            material.clone(),
            transform,
            RenderLayers::layer(new.layer),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::places::tests::example;

    #[test]
    fn a_hand_reaches_through_the_opening_but_not_around_it() {
        // Home's Portal to the Meadow is 1.5 m wide, at (0, 1, -6), and faces +Z.
        let mut app = crate::places::tests::app_with(|app| {
            _ = app.add_plugins((crate::portals::PortalsPlugin, ReachPlugin));
        });
        crate::places::tests::travel(&mut app, &example(""));
        let mut portals = app.world_mut().query::<(&Portal, &Transform)>();
        let (portal, stands) = portals
            .iter(app.world())
            .find(|(portal, _)| portal.name.as_deref() == Some("meadow"))
            .unwrap();
        let head = Vec3::new(0.0, 1.6, -5.5);
        for (hand, reaches) in [
            (Vec3::new(0.2, 1.3, -5.9), true),
            (Vec3::new(0.2, 1.3, -6.5), true),
            (Vec3::new(0.2, 1.3, -5.5), false),
            (Vec3::new(0.9, 1.3, -6.05), false),
        ] {
            assert_eq!(through(portal, stands, head, hand), reaches, "{hand}");
        }
    }
}
