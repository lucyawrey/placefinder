use bevy::camera::primitives::Aabb;
use bevy::camera::visibility::RenderLayers;
use bevy::ecs::system::SystemParam;
use bevy::math::Vec3A;
use bevy::prelude::*;
use rmcp::serde_json::{Value, json};

use crate::loading::Loading;
use crate::places::{Current, Status};
use crate::player::{Eye, Mode, Player};
use crate::portals::{Gate, Gates, Portal};

/// What describing the current Place needs.
#[derive(SystemParam)]
pub struct Scene<'w, 's> {
    parents: Query<'w, 's, &'static ChildOf>,
    nodes: Query<'w, 's, (&'static Name, &'static GlobalTransform)>,
    meshes: Query<'w, 's, (&'static Aabb, &'static GlobalTransform)>,
    player: Query<'w, 's, (&'static GlobalTransform, &'static Player)>,
    pub camera: Query<'w, 's, &'static GlobalTransform, With<Eye>>,
    pub layers: Query<'w, 's, &'static RenderLayers, With<Eye>>,
    portals: Portals<'w, 's>,
    loading: Res<'w, Loading>,
}

impl Scene<'_, '_> {
    pub fn inspect(&self, status: &Status) -> Value {
        let current = status.current.as_ref();
        let named: Vec<Entity> = current
            .into_iter()
            .flat_map(|c| self.portals.children.iter_descendants(c.root))
            .filter(|&entity| self.nodes.contains(entity))
            .collect();
        let nodes: Vec<Value> = named
            .iter()
            .map(|&entity| {
                let (name, transform) = self.nodes.get(entity).unwrap();
                let parent = self
                    .parents
                    .iter_ancestors(entity)
                    .find_map(|a| named.iter().position(|&e| e == a));
                let (scale, rotation, translation) = transform.to_scale_rotation_translation();
                json!({
                    "name": name.as_str(),
                    "parent": parent,
                    "translation": translation.to_array(),
                    "rotation": rotation.to_array(),
                    "scale": scale.to_array(),
                    "bounds": self.bounds(entity),
                })
            })
            .collect();
        let player = self.player.single().ok();
        let feet = player.map(|(at, _)| at.translation());
        let player = player.map(|(at, player)| {
            json!({
                "position": at.translation().to_array(),
                "mode": match player.mode() {
                    Mode::Walking => "walking",
                    Mode::Flying => "flying",
                    Mode::Noclip => "noclip",
                },
                "facing": self.camera.single().ok().map(|c| c.forward().to_array()),
            })
        });
        let portals = current.zip(feet).map(|(c, feet)| self.portals(c, feet));
        json!({
            "address": current.map(|c| c.address.to_string()),
            "manifest": current.map(|c| &c.manifest),
            "nodes": nodes,
            "portals": portals.unwrap_or_default(),
            "player": player,
            "loading": self.loading.0,
            "error": status.error,
        })
    }

    /// The box around the meshes at and under `node`, in world space.
    fn bounds(&self, node: Entity) -> Option<Value> {
        let meshes = std::iter::once(node).chain(self.portals.children.iter_descendants(node));
        let corners = meshes
            .filter_map(|entity| self.meshes.get(entity).ok())
            .flat_map(|(aabb, transform)| {
                [-1.0, 1.0].into_iter().flat_map(move |x| {
                    [(-1.0, -1.0), (-1.0, 1.0), (1.0, -1.0), (1.0, 1.0)].map(|(y, z)| {
                        let corner = aabb.half_extents * Vec3A::new(x, y, z);
                        transform.transform_point((aabb.center + corner).into())
                    })
                })
            });
        let bounds = Aabb::enclosing(corners)?;
        Some(json!({ "min": bounds.min().to_array(), "max": bounds.max().to_array() }))
    }

    fn portals(&self, current: &Current, player: Vec3) -> Vec<Value> {
        let Portals { gates, .. } = &self.portals;
        self.portals
            .of(current)
            .into_iter()
            .map(|(_, portal, at)| {
                let state = match gates.gate(portal, at, player, &current.address) {
                    Gate::Open => "open",
                    Gate::Loading => "loading",
                    Gate::Failed => "failed",
                    Gate::TooFar => "too_far_to_load",
                    Gate::NeverOpens => "never_opens",
                    Gate::BadTarget => "bad_target",
                };
                json!({
                    "name": portal.name,
                    "target": portal.target,
                    "position": at.translation.to_array(),
                    "size": (portal.half_size * 2.0).to_array(),
                    "distance": portal.distance(at, player),
                    "state": state,
                    "lets_through": gates.lets_through(portal, &current.address),
                })
            })
            .collect()
    }
}

/// The Portals of the current Place.
#[derive(SystemParam)]
pub struct Portals<'w, 's> {
    children: Query<'w, 's, &'static Children>,
    portals: Query<'w, 's, (&'static Portal, &'static Transform), (Without<Player>, Without<Eye>)>,
    pub gates: Gates<'w, 's>,
}

impl Portals<'_, '_> {
    /// In the order of the manifest.
    pub fn of(&self, current: &Current) -> Vec<(Entity, &Portal, &Transform)> {
        self.children
            .iter_descendants(current.root)
            .filter_map(|entity| {
                let (portal, at) = self.portals.get(entity).ok()?;
                Some((entity, portal, at))
            })
            .collect()
    }

    pub fn get(&self, entity: Entity) -> Option<(&Portal, &Transform)> {
        self.portals.get(entity).ok()
    }
}
