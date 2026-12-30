use bevy::asset::{AssetPath, embedded_asset, embedded_path};
use bevy::prelude::*;
use bevy::world_serialization::WorldAssetRoot;

use crate::loading::Loading;
use crate::reach::Reaches;

/// Shows each hand's controller as a model of the kind the player holds.
pub struct ControllersPlugin;

impl Plugin for ControllersPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "controllers/htc-vive.glb");
        embedded_asset!(app, "controllers/microsoft-motion-left.glb");
        embedded_asset!(app, "controllers/microsoft-motion-right.glb");
        embedded_asset!(app, "controllers/oculus-touch-left.glb");
        embedded_asset!(app, "controllers/oculus-touch-right.glb");
        embedded_asset!(app, "controllers/valve-index-left.glb");
        embedded_asset!(app, "controllers/valve-index-right.glb");
        app.add_systems(Update, (swap, reach_with, light).chain());
    }
}

/// The OpenXR interaction profiles the app has bindings and models for.
pub const INDEX: &str = "/interaction_profiles/valve/index_controller";
pub const MOTION: &str = "/interaction_profiles/microsoft/motion_controller";
pub const TOUCH: &str = "/interaction_profiles/oculus/touch_controller";
pub const VIVE: &str = "/interaction_profiles/htc/vive_controller";

/// What the buttons and sticks that `vr.rs` binds are called.
pub struct Names {
    /// A stick, or a trackpad.
    pub stick: &'static str,
    pub menu: &'static str,
    pub back: &'static str,
    pub jump: &'static str,
}

impl Names {
    pub fn new(profile: &str) -> Names {
        let (stick, menu, back, jump) = match profile {
            INDEX => ("Stick", "Right B", "Left B", "Right A"),
            MOTION => ("Stick", "Left Menu", "Right Menu", "Right Stick Press"),
            VIVE => (
                "Trackpad",
                "Left Menu",
                "Right Menu",
                "Right Trackpad Middle",
            ),
            _ => ("Stick", "Menu", "Right B", "Right A"),
        };
        Names {
            stick,
            menu,
            back,
            jump,
        }
    }
}

/// The model at a hand's grip.
#[derive(Component, Default, PartialEq)]
pub struct Controller(Option<&'static str>);

impl Controller {
    /// The one for a profile in a hand, 0 left and 1 right.
    pub fn new(profile: &str, hand: usize) -> Controller {
        let [left, right] = match profile {
            INDEX => [
                "controllers/valve-index-left.glb",
                "controllers/valve-index-right.glb",
            ],
            MOTION => [
                "controllers/microsoft-motion-left.glb",
                "controllers/microsoft-motion-right.glb",
            ],
            TOUCH => [
                "controllers/oculus-touch-left.glb",
                "controllers/oculus-touch-right.glb",
            ],
            VIVE => ["controllers/htc-vive.glb"; 2],
            _ => return Controller(None),
        };
        Controller(Some(if hand == 0 { left } else { right }))
    }

    /// The profile of the one in the hand, once it's on.
    pub fn profile(&self) -> Option<&'static str> {
        self.0?;
        [INDEX, MOTION, TOUCH, VIVE].into_iter().find(|profile| {
            [0, 1]
                .iter()
                .any(|&hand| Controller::new(profile, hand) == *self)
        })
    }
}

fn swap(
    controllers: Query<(Entity, &Controller), Changed<Controller>>,
    assets: Res<AssetServer>,
    mut commands: Commands,
) {
    for (hand, controller) in &controllers {
        let mut hand = commands.entity(hand);
        hand.despawn_related::<Children>();
        if let Some(name) = controller.0 {
            let file = AssetPath::from_path_buf(embedded_path!(name)).with_source("embedded");
            let model = assets.load(GltfAssetLabel::Scene(0).from_asset(file));
            hand.with_child((WorldAssetRoot(model), seat(name)));
        }
    }
}

/// Where a model goes from the grip pose. The Index models' origins aren't at SteamVR's grip pose,
/// so these line them up with SteamVR's own models.
fn seat(file: &str) -> Transform {
    let (at, turn) = match file {
        "controllers/valve-index-left.glb" => (
            Vec3::new(-0.0010, -0.0017, -0.0288),
            Vec3::new(-0.0312, 0.0337, -0.0142),
        ),
        "controllers/valve-index-right.glb" => (
            Vec3::new(0.0011, -0.0031, -0.0323),
            Vec3::new(-0.0309, -0.0336, 0.0142),
        ),
        _ => return Transform::IDENTITY,
    };
    Transform::from_translation(at).with_rotation(Quat::from_scaled_axis(turn))
}

fn reach_with(
    meshes: Query<Entity, Added<Mesh3d>>,
    parents: Query<&ChildOf>,
    controllers: Query<(), With<Controller>>,
    mut commands: Commands,
) {
    for mesh in &meshes {
        if parents
            .iter_ancestors(mesh)
            .any(|e| controllers.contains(e))
        {
            commands.entity(mesh).insert(Reaches);
        }
    }
}

/// Nothing lights the loading screen's black space.
fn light(
    loading: Res<Loading>,
    meshes: Query<&MeshMaterial3d<StandardMaterial>, With<Reaches>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    for material in &meshes {
        if materials
            .get(material)
            .is_some_and(|m| m.unlit != loading.0)
            && let Some(mut material) = materials.get_mut(material)
        {
            material.unlit = loading.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// Waits until the hand's model shows, and gives the names of its parts.
    fn parts(app: &mut App) -> Vec<String> {
        let start = Instant::now();
        loop {
            app.update();
            let mut meshes = app
                .world_mut()
                .query_filtered::<&ChildOf, (With<Reaches>, With<Mesh3d>)>();
            let parts: Vec<Entity> = meshes.iter(app.world()).map(ChildOf::parent).collect();
            if !parts.is_empty() {
                let names = parts
                    .iter()
                    .filter_map(|part| app.world().get::<Name>(*part));
                return names.map(Name::to_string).collect();
            }
            assert!(start.elapsed() < Duration::from_secs(20), "no model");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_hand_shows_the_controller_it_holds() {
        let mut app = crate::places::tests::app_with(|app| {
            _ = app.add_plugins(ControllersPlugin);
        });
        let grip = (Controller::default(), Transform::default());
        let hand = app.world_mut().spawn((grip, Visibility::default())).id();
        app.update();
        assert!(app.world().get::<Children>(hand).is_none());

        let mut seen = Vec::new();
        for profile in [INDEX, MOTION, TOUCH, VIVE] {
            for side in 0..2 {
                app.world_mut()
                    .entity_mut(hand)
                    .insert(Controller::new(profile, side));
                assert_eq!(Controller::new(profile, side).profile(), Some(profile));
                app.update();
                seen.push(parts(&mut app));
                assert_eq!(app.world().get::<Children>(hand).unwrap().len(), 1);
            }
        }
        assert_ne!(seen[0], seen[2], "a different model for each");

        app.world_mut()
            .entity_mut(hand)
            .insert(Controller::new("another", 0));
        app.update();
        assert!(app.world().get::<Children>(hand).is_none());
    }
}
