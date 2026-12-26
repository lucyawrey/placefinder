use std::time::{Duration, Instant};

use bevy::input::mouse::AccumulatedMouseMotion;
use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions};
use bevy_mod_xr::session::{XrState, session_running};
use place::{Back, Text};
use rmcp::serde_json::{Value, json};

use super::scene::Portals;
use super::{Inbox, Reply};
use crate::loading::Loading;
use crate::places::{Arrived, Status, Travel, Traveling};
use crate::player::{Collision, Eye, Mode, Movement, Player, Showing, Walking};
use crate::portals::LastEye;

/// Lets agents move the player. The player's own movement always wins.
pub struct MovesPlugin;

impl Plugin for MovesPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Walk>()
            .add_systems(FixedUpdate, steer.before(Walking))
            .add_systems(
                Update,
                (
                    answer.before(Traveling),
                    watch.after(Traveling).after(Showing),
                ),
            );
    }
}

pub enum Request {
    Move {
        position: Option<Vec3>,
        look_at: Option<Vec3>,
        /// Starts or stops flying.
        fly: Option<bool>,
        /// Whether to move them even where the Place locks movement.
        ignore_lock: bool,
    },
    WalkTo(Target),
}

pub enum Target {
    Point(Vec3),
    /// A Portal's name.
    Portal(String),
    /// A Portal's place in the manifest's list.
    PortalNumber(usize),
}

/// Under the MCP's own limit, so a walk that takes too long can still say where it got to.
const LONGEST_WALK: Duration = Duration::from_secs(25);
/// How close to a point counts as there, in metres across the ground.
const THERE: f32 = 0.2;
/// How far from a Portal a walk waits for it, unless its destination only loads nearer, and how
/// far past it a walk through aims.
const CLEAR_OF_PORTAL: f32 = 1.0;
/// A walk that gets less than this nearer in `STUCK_AFTER` seconds is blocked.
const PROGRESS: f32 = 0.05;
const STUCK_AFTER: f32 = 1.0;
const TRAVEL_FAILED: &str = "travel_failed";

/// The walk under way.
#[derive(Resource, Default)]
struct Walk(Option<Underway>);

struct Underway {
    goal: Vec3,
    portal: Option<Entity>,
    stage: Stage,
    started: Instant,
    /// How far the goal was when progress was last checked, and the seconds until it's checked
    /// again.
    check: (f32, f32),
    /// Whether walking into a Portal has started a travel.
    traveling: bool,
    stopped: Option<&'static str>,
    reply: Reply<Value>,
}

#[derive(PartialEq)]
enum Stage {
    Walk,
    /// In front of a Portal that doesn't let anyone through yet.
    Wait,
    /// Into the Portal.
    Enter,
}

impl Underway {
    /// Makes `goal` the point to walk to, and turns toward it.
    fn aim(&mut self, goal: Vec3, player: &mut Player, transform: &mut Transform) {
        self.goal = goal;
        self.check = (f32::INFINITY, 0.0);
        let to = goal - player.feet();
        if to.xz().length() > THERE {
            player.face(transform, (-to.x).atan2(-to.z));
        }
    }

    fn distance(&self, player: &Player) -> f32 {
        (self.goal - player.feet()).xz().length()
    }

    fn answer(self, stopped: &str, status: &Status, player: &Player) {
        let mut answer = whereabouts(status, player);
        answer["stopped"] = stopped.into();
        if stopped == TRAVEL_FAILED {
            answer["error"] = json!(status.error);
        }
        _ = self.reply.send(Ok(answer));
    }
}

fn whereabouts(status: &Status, player: &Player) -> Value {
    json!({
        "address": status.current.as_ref().map(|c| c.address.to_string()),
        "position": player.feet().to_array(),
        "facing": player.facing().to_array(),
    })
}

fn answer(
    inbox: Res<Inbox<(Request, Reply<Value>)>>,
    headset: Option<Res<XrState>>,
    status: Res<Status>,
    portals: Portals,
    mut player: Query<(&mut Transform, &mut Player), Without<Eye>>,
    mut eye: Query<&mut Transform, With<Eye>>,
    mut last_eye: ResMut<LastEye>,
    mut walk: ResMut<Walk>,
) {
    let headset = session_running(headset);
    for (request, reply) in inbox.0.lock().unwrap().try_iter() {
        if headset {
            _ = reply.send(Err(Text::mcp_headset.get().into()));
            continue;
        }
        let current = status.current.as_ref();
        let (Some(current), Ok((mut transform, mut player)), Ok(mut eye)) = (
            current.filter(|c| c.manifest.spawn.is_some()),
            player.single_mut(),
            eye.single_mut(),
        ) else {
            _ = reply.send(Err(Text::mcp_no_scene.get().into()));
            continue;
        };
        let (goal, portal) = match request {
            Request::Move {
                position,
                look_at,
                fly,
                ignore_lock,
            } => {
                let breaks_rules = position.is_some() || fly == Some(true);
                if breaks_rules && current.manifest.movement.locked && !ignore_lock {
                    _ = reply.send(Err(Text::mcp_locked.get().into()));
                    continue;
                }
                if let Some(feet) = position {
                    player.put(&mut transform, feet);
                    // A jump past a Portal isn't walking through it.
                    last_eye.0 = None;
                }
                if let Some(on) = fly {
                    player.fly(on);
                }
                if breaks_rules && let Some(walk) = walk.0.take() {
                    walk.answer("moved", &status, &player);
                }
                if let Some(at) = look_at {
                    player.look_at(&mut transform, &mut eye, at);
                }
                _ = reply.send(Ok(whereabouts(&status, &player)));
                continue;
            }
            Request::WalkTo(Target::Point(point)) => (point, None),
            Request::WalkTo(target) => {
                let mut portals = portals.of(current).into_iter();
                let found = match target {
                    Target::PortalNumber(number) => portals.nth(number),
                    Target::Portal(name) => {
                        portals.find(|(_, p, _)| p.name.as_ref() == Some(&name))
                    }
                    Target::Point(_) => None,
                };
                let Some((entity, portal, at)) = found else {
                    _ = reply.send(Err(Text::mcp_no_portal.get().into()));
                    continue;
                };
                let behind = (at.rotation.inverse() * (player.feet() - at.translation)).z < 0.0;
                let toward_us = match portal.back {
                    Back::Portal if behind => at.forward(),
                    _ => at.back(),
                };
                let clear = CLEAR_OF_PORTAL.min(portal.load_distance / 2.0);
                (at.translation + toward_us * clear, Some(entity))
            }
        };
        if let Some(walk) = walk.0.take() {
            walk.answer("replaced", &status, &player);
        }
        let mut underway = Underway {
            goal,
            portal,
            stage: Stage::Walk,
            started: Instant::now(),
            check: (f32::INFINITY, 0.0),
            traveling: false,
            stopped: None,
            reply,
        };
        player.fly(false);
        underway.aim(goal, &mut player, &mut transform);
        walk.0 = Some(underway);
    }
}

/// Points each tick of walking at the goal. The last one is shorter, so it doesn't overshoot.
fn steer(
    walk: Res<Walk>,
    loading: Res<Loading>,
    movement: Res<Movement>,
    time: Res<Time>,
    mut player: Single<&mut Player>,
) {
    let walk = walk.0.as_ref().filter(|w| w.stopped.is_none());
    if let Some(walk) = walk.filter(|w| w.stage != Stage::Wait && !loading.0) {
        let to = (walk.goal - player.feet()).with_y(0.0);
        let step = movement.0.speed * time.delta_secs();
        player.wish((to / step).clamp_length_max(1.0));
    }
}

/// Moves the walk on, and answers once it has stopped.
fn watch(
    mut walk: ResMut<Walk>,
    mut arrived: MessageReader<Arrived>,
    mut travel: MessageReader<Travel>,
    headset: Option<Res<XrState>>,
    status: Res<Status>,
    loading: Res<Loading>,
    collision: Res<Collision>,
    portals: Portals,
    cursor: Single<&CursorOptions>,
    mouse: Res<AccumulatedMouseMotion>,
    time: Res<Time>,
    mut player: Single<(&mut Transform, &mut Player), Without<Eye>>,
) {
    let arrived = arrived.read().last();
    let entered = travel.read().any(|t| t.crossing.is_some());
    let headset = session_running(headset);
    let Some(underway) = &mut walk.0 else {
        return;
    };
    let (transform, player) = &mut *player;
    underway.traveling |= entered;
    let looking = cursor.grab_mode != CursorGrabMode::None && mouse.delta != Vec2::ZERO;
    let out_of_time = underway.started.elapsed() > LONGEST_WALK;
    if underway.stopped.is_none() {
        underway.stopped = if let Some(arrived) = arrived {
            Some(match arrived.crossing {
                Some(_) => "went_through_portal",
                None => "moved",
            })
        } else if underway.traveling && status.loading.is_none() {
            Some(TRAVEL_FAILED)
        } else if player.moving() || player.mode() != Mode::Walking || looking || headset {
            Some("player_took_over")
        } else if out_of_time {
            Some("out_of_time")
        } else if loading.0 || matches!(*collision, Collision::None) {
            None
        } else {
            underway.advance(&portals, &status, &time, player, transform)
        };
    }
    // A Place that was just walked into may still be hidden by the loading screen.
    if let Some(stopped) = underway.stopped.filter(|_| !loading.0 || out_of_time) {
        let walk = walk.0.take().expect("it's under way");
        walk.answer(stopped, &status, player);
    }
}

impl Underway {
    /// Goes on to the next stage once this one's done, or says why the walk is over.
    fn advance(
        &mut self,
        portals: &Portals,
        status: &Status,
        time: &Time,
        player: &mut Player,
        transform: &mut Transform,
    ) -> Option<&'static str> {
        let distance = self.distance(player);
        if self.stage != Stage::Wait && distance > THERE {
            self.check.1 -= time.delta_secs();
            if self.check.1 <= 0.0 {
                if self.check.0 - distance < PROGRESS {
                    return Some("blocked");
                }
                self.check = (distance, STUCK_AFTER);
            }
            return None;
        }
        // Someone who was flying may still be falling.
        if self.stage == Stage::Walk && !player.standing() {
            return None;
        }
        let portal = self.portal.and_then(|p| portals.get(p));
        let Some(((portal, at), current)) = portal.zip(status.current.as_ref()) else {
            return Some("arrived");
        };
        if self.stage == Stage::Enter {
            return Some("passed_portal");
        }
        self.stage = Stage::Wait;
        if portals.gates.lets_through(portal, &current.address) {
            self.stage = Stage::Enter;
            let across = (at.translation - self.goal).with_y(0.0);
            let past = at.translation + across.normalize() * CLEAR_OF_PORTAL;
            self.aim(past, player, transform);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::tests::{begin, call, call_each_frame, load, mcp_app, text};
    use crate::places::tests::{AllReady, current, example, hold_key, ruled, tap};
    use crate::portals::Portal;

    /// Walks, calling `each_frame` with the number of frames so far.
    fn walk(
        app: &mut App,
        port: u16,
        to: Value,
        mut each_frame: impl FnMut(&mut App, u32),
    ) -> Value {
        let mut frame = 0;
        let walked = call_each_frame(app, port, "walk_to", to, |app| {
            each_frame(app, frame);
            frame += 1;
        });
        walked["structuredContent"].clone()
    }

    fn position(whereabouts: &Value) -> Vec3 {
        let axis = |i: usize| whereabouts["position"][i].as_f64().unwrap() as f32;
        Vec3::new(axis(0), axis(1), axis(2))
    }

    fn put(app: &mut App, port: u16, position: [f32; 3]) {
        call(app, port, "move_player", json!({ "position": position }));
    }

    const INSIDE_HOMES_CRATE: Vec3 = Vec3::new(-3.0, 0.1, -3.0);

    fn second(app: &mut App) {
        for _ in 0..64 {
            app.update();
        }
    }

    fn player(app: &mut App) -> Vec3 {
        let scene = call(
            app,
            app.world().resource::<super::super::McpPort>().0,
            "inspect_scene",
            json!({}),
        );
        position(&scene["structuredContent"]["player"])
    }

    #[test]
    fn walks_to_a_point() {
        let (mut app, port) = mcp_app();
        load(&mut app, port, "meadow");
        let goal = player(&mut app) + Vec3::new(1.0, 0.0, -2.0);
        let walked = walk(
            &mut app,
            port,
            json!({ "position": goal.to_array() }),
            |_, _| {},
        );
        assert_eq!(walked["stopped"], "arrived", "{walked}");
        assert!(
            position(&walked).xz().distance(goal.xz()) <= THERE,
            "{walked}"
        );
    }

    #[test]
    fn a_wall_blocks_a_walk() {
        let (mut app, port) = mcp_app();
        load(&mut app, port, "collision-test");
        put(&mut app, port, [4.0, 0.0, 7.5]);
        let walked = walk(
            &mut app,
            port,
            json!({ "position": [4.0, 0.0, 2.0] }),
            |_, _| {},
        );
        assert_eq!(walked["stopped"], "blocked", "{walked}");
    }

    #[test]
    fn walks_through_portals_that_open_and_that_never_do() {
        let (mut app, port) = mcp_app();
        load(&mut app, port, "");
        let walked = walk(&mut app, port, json!({ "portal": "meadow" }), |_, _| {});
        assert_eq!(walked["stopped"], "went_through_portal", "{walked}");
        assert_eq!(walked["address"], format!("{}#home", example("meadow")));

        load(&mut app, port, "");
        let walked = walk(&mut app, port, json!({ "portal": 2 }), |_, _| {});
        assert_eq!(walked["stopped"], "went_through_portal", "{walked}");
        assert_eq!(walked["address"], example("ui-test"));

        let nowhere = call(
            &mut app,
            port,
            "walk_to",
            json!({ "position": [0.0, 0.0, 0.0] }),
        );
        assert_eq!(text(&nowhere), Text::mcp_no_scene.get());
    }

    #[test]
    fn a_walk_says_why_a_portal_led_nowhere() {
        let (mut app, port) = mcp_app();
        load(&mut app, port, "");
        let mut portals = app.world_mut().query::<&mut Portal>();
        for mut portal in portals.iter_mut(app.world_mut()) {
            portal.target = "missing".into();
        }
        let walked = walk(&mut app, port, json!({ "portal": "meadow" }), |_, _| {});
        assert_eq!(walked["stopped"], TRAVEL_FAILED, "{walked}");
        assert!(walked["error"].is_string(), "{walked}");
        let scene = call(&mut app, port, "inspect_scene", json!({}));
        let portal = &scene["structuredContent"]["portals"][0];
        assert_eq!(
            (&portal["state"], &portal["lets_through"]),
            (&json!("failed"), &json!(true))
        );
    }

    #[test]
    fn a_walk_gets_near_enough_for_a_portal_to_load() {
        let (mut app, port) = mcp_app();
        load(&mut app, port, "");
        let mut portals = app.world_mut().query::<&mut Portal>();
        for mut portal in portals.iter_mut(app.world_mut()) {
            portal.load_distance = 0.5;
        }
        let walked = walk(&mut app, port, json!({ "portal": "meadow" }), |_, _| {});
        assert_eq!(walked["stopped"], "went_through_portal", "{walked}");
    }

    #[test]
    fn a_walk_waits_for_a_portal_and_for_loading() {
        let (mut app, port) = mcp_app();
        load(&mut app, port, "");
        app.insert_resource(AllReady(false));
        put(&mut app, port, [0.0, 0.0, -2.0]);
        let walked = walk(
            &mut app,
            port,
            json!({ "portal": "meadow" }),
            |app, frame| {
                let mut status = app.world_mut().resource_mut::<Status>();
                match frame {
                    10 => status.loading = Some("elsewhere".into()),
                    90 => status.loading = None,
                    200 => _ = app.insert_resource(AllReady(true)),
                    _ => {}
                }
            },
        );
        assert_eq!(walked["stopped"], "went_through_portal", "{walked}");
    }

    #[test]
    fn a_walk_ends_when_something_else_moves_the_player() {
        let (mut app, port) = mcp_app();
        let mut stopped = |act: fn(&mut App, u16)| {
            load(&mut app, port, "");
            let walked = walk(
                &mut app,
                port,
                json!({ "portal": "meadow" }),
                |app, frame| {
                    if frame == 30 {
                        act(app, port);
                    }
                },
            );
            assert_eq!(current(&app), walked["address"]);
            walked["stopped"].as_str().unwrap().to_string()
        };
        let put =
            |_: &mut App, port| _ = begin(port, "move_player", json!({ "position": [0, 0, 0] }));
        assert_eq!(stopped(put), "moved");
        let again =
            |_: &mut App, port| _ = begin(port, "walk_to", json!({ "position": [0, 0, 4] }));
        assert_eq!(stopped(again), "replaced");
        let travel = |app: &mut App, _| {
            app.world_mut().write_message(Travel {
                target: example("meadow"),
                from_portal: false,
                crossing: None,
            });
        };
        assert_eq!(stopped(travel), "moved");
        assert_eq!(
            stopped(|app, _| hold_key(app, KeyCode::KeyA)),
            "player_took_over"
        );
    }

    #[test]
    fn moving_past_an_open_portal_does_not_go_through_it() {
        let (mut app, port) = mcp_app();
        load(&mut app, port, "");
        put(&mut app, port, [0.0, 0.0, -5.9]);
        let open = |app: &mut App| {
            let scene = call(app, port, "inspect_scene", json!({}));
            scene["structuredContent"]["portals"][0]["state"] == "open"
        };
        assert!((0..500).any(|_| open(&mut app)));
        put(&mut app, port, [0.0, 0.0, -6.1]);
        assert_eq!(player(&mut app).xz(), Vec2::new(0.0, -6.1));
        assert_eq!(current(&app), example(""));
    }

    #[test]
    fn a_player_put_in_the_air_falls_unless_they_fly() {
        let (mut app, port) = mcp_app();
        load(&mut app, port, "");
        let above = Vec3::new(0.0, 3.0, 4.0);
        put(&mut app, port, above.to_array());
        second(&mut app);
        assert!(player(&mut app).y < 0.1);
        for spot in [above, INSIDE_HOMES_CRATE] {
            let there = json!({ "position": spot.to_array(), "fly": true });
            call(&mut app, port, "move_player", there);
            second(&mut app);
            assert_eq!(player(&mut app), spot);
        }
        let scene = call(&mut app, port, "inspect_scene", json!({}));
        assert_eq!(scene["structuredContent"]["player"]["mode"], "flying");
        put(&mut app, port, above.to_array());
        hold_key(&mut app, KeyCode::KeyA);
        second(&mut app);
        assert!((player(&mut app).y - above.y).abs() < 0.01);
        call(&mut app, port, "move_player", json!({ "fly": false }));
        second(&mut app);
        assert!(player(&mut app).y < 0.1);
    }

    #[test]
    fn a_walk_lands_a_flying_player_and_ends_when_they_fly() {
        let (mut app, port) = mcp_app();
        load(&mut app, port, "");
        let above = json!({ "position": [0, 3, 4], "fly": true });
        call(&mut app, port, "move_player", above);
        let goal = json!({ "position": [4, 0, 4] });
        let walked = walk(&mut app, port, goal.clone(), |_, _| {});
        assert_eq!(walked["stopped"], "arrived", "{walked}");
        assert!(player(&mut app).y < 0.1);
        let above = json!({ "position": [0, 10, -4.8], "fly": true });
        call(&mut app, port, "move_player", above);
        let walked = walk(&mut app, port, json!({ "portal": "meadow" }), |_, _| {});
        assert_eq!(walked["stopped"], "went_through_portal", "{walked}");
        load(&mut app, port, "");
        put(&mut app, port, [0.0, 0.0, 4.0]);
        let walked = walk(&mut app, port, goal, |app, frame| {
            if frame == 20 {
                tap(app, KeyCode::KeyF);
            }
        });
        assert_eq!(walked["stopped"], "player_took_over", "{walked}");
    }

    #[test]
    fn a_locked_place_keeps_the_player_unless_the_lock_is_ignored() {
        let (mut app, port) = mcp_app();
        load(&mut app, port, &ruled("mcp-locked", "locked = true"));
        let start = player(&mut app);
        let to =
            |ignore| json!({ "position": [1, 0, 1], "look_at": [5, 1, 1], "ignore_lock": ignore });
        let refused = call(&mut app, port, "move_player", to(false));
        assert_eq!(text(&refused), Text::mcp_locked.get());
        assert_eq!(player(&mut app), start);
        let turned = call(
            &mut app,
            port,
            "move_player",
            json!({ "look_at": [5, 1, 0] }),
        );
        assert_eq!(turned["isError"], false, "{turned}");
        let goal = json!({ "position": [1, 0, 0] });
        let walked = walk(&mut app, port, goal, |_, _| {});
        assert_eq!(walked["stopped"], "arrived", "{walked}");
        let refused = call(&mut app, port, "move_player", json!({ "fly": true }));
        assert_eq!(text(&refused), Text::mcp_locked.get());
        let landed = call(&mut app, port, "move_player", json!({ "fly": false }));
        assert_eq!(landed["isError"], false, "{landed}");
        call(&mut app, port, "move_player", to(true));
        assert_eq!(player(&mut app).xz(), Vec2::new(1.0, 1.0));
    }

    #[test]
    fn looks_at_a_point() {
        let (mut app, port) = mcp_app();
        load(&mut app, port, "");
        let at = json!({ "position": [0, 0, 4], "look_at": [3, 1.6, 4] });
        let moved = call(&mut app, port, "move_player", at);
        let facing = &moved["structuredContent"]["facing"];
        assert!(facing[0].as_f64().unwrap() > 0.999, "{facing}");
        let scene = call(&mut app, port, "inspect_scene", json!({}));
        let seen = &scene["structuredContent"]["player"]["facing"];
        assert!(seen[0].as_f64().unwrap() > 0.999, "{seen}");
    }
}
