use std::sync::Arc;

use parry3d::math::{Pose, Rotation, Vector};
use parry3d::query::{self, PointQuery, Ray, RayCast, ShapeCastOptions};
use parry3d::shape::{
    Capsule, Compound, ConvexPolyhedron, Shape, SharedShape, TriMesh, TriMeshFlags,
};

pub use parry3d::math::Vector as Vec3;

/// Kept between the body and what it rests against, so moving along a surface doesn't hit it.
const SKIN: f32 = 0.01;
const SLIDES: usize = 4;
/// Meshes smaller than this across, in meters, with more than `DENSE` triangles collide as a
/// convex hull of at most `HULL_POINTS` points: testing every triangle of a dense prop is slow.
const SMALL: f32 = 2.0;
const DENSE: usize = 64;
const HULL_POINTS: usize = 64;

#[derive(Clone, Debug)]
pub struct Settings {
    /// Meters, feet to top.
    pub height: f32,
    pub radius: f32,
    /// Meters per second.
    pub speed: f32,
    /// Meters per second squared.
    pub gravity: f32,
    /// The highest ledge walked up without jumping, in meters.
    pub step_height: f32,
    /// Degrees from level; anything steeper is a wall.
    pub max_slope: f32,
    pub jump_height: f32,
    /// Falling this many meters below the spawn point returns the player to it.
    pub respawn_depth: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            height: 1.8,
            radius: 0.3,
            speed: 4.0,
            gravity: 20.0,
            step_height: 0.35,
            max_slope: 60.0,
            jump_height: 1.0,
            respawn_depth: 100.0,
        }
    }
}

impl Settings {
    /// Meters per second upward, as a jump starts.
    pub fn jump_speed(&self) -> f32 {
        (2.0 * self.gravity * self.jump_height).sqrt()
    }
}

/// One mesh to collide with, in world space.
pub struct Solid {
    pub points: Vec<Vec3>,
    pub triangles: Vec<[u32; 3]>,
    /// Keeps the triangles even of a small, dense mesh.
    pub exact: bool,
}

/// What the player collides with, in world space: triangles, and convex hulls standing in for
/// small, dense meshes.
pub struct World {
    mesh: Option<Arc<TriMesh>>,
    hulls: Option<Compound>,
}

impl World {
    pub fn new(solids: impl IntoIterator<Item = Solid>) -> World {
        let mut vertices = Vec::new();
        let mut triangles = Vec::new();
        let mut hulls = Vec::new();
        for solid in solids {
            let simple = (!solid.exact).then(|| hull(&solid.points, solid.triangles.len()));
            match simple.flatten() {
                Some(hull) => hulls.push((Pose::IDENTITY, hull)),
                None => {
                    let first = vertices.len() as u32;
                    vertices.extend(solid.points);
                    triangles.extend(solid.triangles.into_iter().map(|t| t.map(|i| first + i)));
                }
            }
        }
        let flags = TriMeshFlags::FIX_INTERNAL_EDGES_TWO_SIDED;
        World {
            mesh: (!triangles.is_empty())
                .then(|| TriMesh::with_flags(vertices, triangles, flags).ok())
                .flatten()
                .map(Arc::new),
            hulls: (!hulls.is_empty()).then(|| Compound::new(hulls)),
        }
    }

    /// A copy with more boxes, each given by its middle, its rotation and half its size.
    pub fn with_boxes(&self, boxes: impl IntoIterator<Item = (Vec3, Rotation, Vec3)>) -> World {
        let mut hulls: Vec<_> = (self.hulls.iter())
            .flat_map(|hulls| hulls.shapes().iter().cloned())
            .collect();
        hulls.extend(boxes.into_iter().map(|(middle, rotation, half)| {
            let shape = SharedShape::cuboid(half.x, half.y, half.z);
            (Pose::from_parts(middle, rotation), shape)
        }));
        World {
            mesh: self.mesh.clone(),
            hulls: (!hulls.is_empty()).then(|| Compound::new(hulls)),
        }
    }

    /// How far `to` is past the first surface on the straight line from `from`, or 0 when
    /// nothing is in between.
    pub fn blocked(&self, from: Vec3, to: Vec3) -> f32 {
        let length = from.distance(to);
        if length < 1e-5 {
            return 0.0;
        }
        let ray = Ray::new(from, (to - from) / length);
        let mesh = self
            .mesh
            .iter()
            .filter_map(|m| m.cast_local_ray(&ray, length, false));
        let hulls = self
            .hulls
            .iter()
            .filter_map(|h| h.cast_local_ray(&ray, length, true));
        mesh.chain(hulls)
            .min_by(f32::total_cmp)
            .map_or(0.0, |hit| length - hit)
    }

    /// How far the convex hull of `points` is from the nearest surface, or 0 when it touches one.
    pub fn clearance(&self, points: &[Vec3]) -> f32 {
        let Some(hull) = ConvexPolyhedron::from_convex_hull(points) else {
            return f32::INFINITY;
        };
        self.solids()
            .filter_map(|solid| {
                query::distance(&Pose::IDENTITY, &hull, &Pose::IDENTITY, solid).ok()
            })
            .map(|d| d.distance)
            .fold(f32::INFINITY, f32::min)
    }

    fn solids(&self) -> impl Iterator<Item = &dyn Shape> {
        let mesh = self.mesh.iter().map(|m| &**m as &dyn Shape);
        mesh.chain(self.hulls.iter().map(|h| h as &dyn Shape))
    }
}

/// A simplified convex hull standing in for a small mesh of more than `DENSE` triangles, or `None`
/// to keep its triangles, as for a mesh collapsed to a point.
fn hull(points: &[Vec3], triangles: usize) -> Option<SharedShape> {
    let (min, max) = points.iter().fold((Vec3::MAX, Vec3::MIN), |(lo, hi), &p| {
        (lo.min(p), hi.max(p))
    });
    if triangles <= DENSE || (max - min).max_element() >= SMALL {
        return None;
    }
    // The farthest point in each of `HULL_POINTS` directions spread evenly over a sphere.
    let golden = std::f32::consts::PI * (3.0 - 5f32.sqrt());
    let extremes: Vec<Vec3> = (0..HULL_POINTS)
        .map(|i| {
            let y = 1.0 - 2.0 * (i as f32 + 0.5) / HULL_POINTS as f32;
            let (sin, cos) = (golden * i as f32).sin_cos();
            let ring = (1.0 - y * y).sqrt();
            let direction = Vec3::new(ring * cos, y, ring * sin);
            *points
                .iter()
                .max_by(|a, b| a.dot(direction).total_cmp(&b.dot(direction)))
                .expect("a dense mesh has points")
        })
        .collect();
    SharedShape::convex_hull(&extremes)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct State {
    pub feet: Vec3,
    pub velocity: Vec3,
    pub standing: bool,
    pub spawn: Vec3,
}

impl State {
    pub fn at(spawn: Vec3) -> State {
        State {
            feet: spawn,
            velocity: Vec3::ZERO,
            standing: false,
            spawn,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Input {
    /// In world space, at most 1 long. Walking leaves out its height.
    pub wish: Vec3,
    pub jump: bool,
}

/// Places the player at `at`, lifted onto the top of any solid mesh `at` is inside.
pub fn spawn(world: &World, at: Vec3) -> State {
    State {
        feet: lift(world, at),
        ..State::at(at)
    }
}

/// The point, raised out of any solid it's inside.
pub fn lift(world: &World, at: Vec3) -> Vec3 {
    let mut feet = at;
    if let Some(hulls) = &world.hulls
        && hulls.contains_local_point(feet)
        && let Some(exit) = hulls.cast_local_ray(&Ray::new(feet, Vec3::Y), f32::MAX, false)
    {
        feet.y += exit + SKIN;
    }
    if let Some(mesh) = &world.mesh {
        // Inside a closed mesh, a ray straight up meets the back of its upward-facing top.
        // Only checked here: from below, an upper story's floor faces up too.
        while let Some(hit) =
            mesh.cast_ray_and_get_normal(&Pose::IDENTITY, &Ray::new(feet, Vec3::Y), f32::MAX, false)
        {
            // The hit's normal faces the ray; the triangle's own normal says which side was hit.
            let normal = mesh.triangle(hit.subshape).normal();
            if !normal.is_some_and(|n| n.y > 0.0) {
                break;
            }
            feet.y += hit.time_of_impact + SKIN;
        }
    }
    feet
}

/// Whether a player's body has room with its feet here, neither touching nor inside anything.
pub fn fits(world: &World, settings: &Settings, feet: Vec3) -> bool {
    !touches(world, settings, feet) && !inside(world, settings, feet)
}

fn touches(world: &World, settings: &Settings, feet: Vec3) -> bool {
    let pose = Body { world, settings }.pose(feet);
    let body = Capsule::new_y(
        settings.height / 2.0 - settings.radius,
        settings.radius - SKIN,
    );
    world.solids().any(|solid| {
        query::distance(&pose, &body, &Pose::IDENTITY, solid).is_ok_and(|d| d.distance == 0.0)
    })
}

/// Also true under a floor that's only a surface.
fn inside(world: &World, settings: &Settings, feet: Vec3) -> bool {
    let middle = feet + Vec3::Y * settings.height / 2.0;
    lift(world, middle) != middle
}

/// How far to the sides `make_room` looks, in meters.
const ASIDE: [f32; 6] = [0.1, 0.2, 0.35, 0.5, 0.75, 1.0];

/// Where a player standing at `feet` in `before` stands once it has changed into `world`: the same
/// spot, or the nearest one with room if the change left none there. `None` if there's none near.
pub fn make_room(
    world: &World,
    before: Option<&World>,
    settings: &Settings,
    feet: Vec3,
) -> Option<Vec3> {
    let touched = before.is_some_and(|b| touches(b, settings, feet));
    let covered = before.is_some_and(|b| inside(b, settings, feet));
    let room = |at: Vec3| {
        (touched || !touches(world, settings, at)) && (covered || !inside(world, settings, at))
    };
    let up = Some(lift(world, feet)).filter(|up| up.y - feet.y < settings.height);
    let aside = ASIDE.iter().flat_map(|&far| {
        (0..8).map(move |i| {
            let (sin, cos) = (i as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
            feet + Vec3::new(cos, 0.0, sin) * far
        })
    });
    let spots = [feet].into_iter().chain(up).chain(aside);
    spots.into_iter().find(|&at| room(at))
}

/// Advances the player by `dt` seconds.
pub fn step(world: &World, settings: &Settings, state: State, input: Input, dt: f32) -> State {
    let state = match world.solids().next() {
        Some(_) => Body { world, settings }.advance(state, input, dt),
        None => fall(settings, state, dt),
    };
    if state.feet.y < state.spawn.y - settings.respawn_depth {
        return spawn(world, state.spawn);
    }
    state
}

/// Moves the player across the ground by `by`'s horizontal part, colliding and stepping up
/// ledges as walking does.
pub fn shift(world: &World, settings: &Settings, state: State, by: Vec3) -> State {
    let across = Vec3::new(by.x, 0.0, by.z);
    let feet = match world.solids().next() {
        None => state.feet + across,
        Some(_) if across.length() < 1e-5 => state.feet,
        Some(_) => {
            let body = Body { world, settings };
            match state.standing {
                true => body.walk(state.feet, across),
                false => body.slide(state.feet, across, Climb::Walkable),
            }
        }
    };
    State { feet, ..state }
}

/// Where walking straight `across` from `feet` leads, if nothing is in the way and there's ground
/// all along.
pub fn path(world: &World, settings: &Settings, feet: Vec3, across: Vec3) -> Option<Vec3> {
    let body = Body { world, settings };
    let steps = (across.length() / settings.radius).ceil();
    let step = across / steps;
    let mut at = feet;
    for _ in 0..steps as usize {
        let next = body.walk(at, step);
        let gone = Vec3::new(next.x - at.x, 0.0, next.z - at.z);
        if gone.distance(step) > SKIN {
            return None;
        }
        let (drop, _) = body.ground(next, settings.step_height)?;
        at = next - Vec3::Y * drop;
    }
    Some(at)
}

/// Where a player who gets to `at`, on a surface, stands: beside any wall there, on ground they can
/// walk on.
pub fn stand(world: &World, settings: &Settings, at: Vec3) -> Option<Vec3> {
    let body = Body { world, settings };
    let above = at + Vec3::Y * SKIN;
    let beside = body.push_out(above);
    let (drop, _) = body.ground(beside, settings.step_height)?;
    let feet = beside - Vec3::Y * drop;
    // Out of a thin wall may be on its other side.
    let same_side = world.blocked(above, beside + Vec3::Y * settings.radius) == 0.0;
    (same_side && fits(world, settings, feet)).then_some(feet)
}

/// What's in the way of a tick of walking, besides the world.
pub enum Way {
    Clear,
    Blocked,
    /// It got to somewhere that ends the walk.
    There,
}

/// Seconds, as long as the client's.
const TICK: f32 = 1.0 / 64.0;
/// The most ticks a walk is simulated for, in all its tries.
const TICKS: usize = 500;
/// How near a walk has to get, in meters across the ground.
const NEAR: f32 = 0.1;
/// How far under both its ends a walk may fall, in meters.
const DEEPEST: f32 = 5.0;

/// How the player is after walking straight from `from` to `to`, dropping off edges, and jumping
/// at gaps and ledges where that doesn't get there. `way` judges each tick.
pub fn walk_to(
    world: &World,
    settings: &Settings,
    from: State,
    to: Vec3,
    way: impl Fn(&State, &State) -> Way,
) -> Option<State> {
    let across = |feet: Vec3| Vec3::new(to.x - feet.x, 0.0, to.z - feet.z);
    let lowest = from.feet.y.min(to.y) - DEEPEST;
    let mut ticks = 0..TICKS;
    // Where to start from, and whether with a jump.
    let mut tries = vec![(from, false)];
    while let Some((start, mut jump)) = tries.pop() {
        let jumped = jump;
        let mut state = start;
        while state.feet.y > lowest {
            ticks.next()?;
            let left = across(state.feet);
            let level = (to.y - state.feet.y).abs() <= settings.step_height;
            if state.standing && level && left.length() < NEAR {
                return Some(state);
            }
            let wish = (left / (settings.speed * TICK)).clamp_length_max(1.0);
            let next = step(world, settings, state, Input { wish, jump }, TICK);
            match way(&state, &next) {
                Way::Clear => {}
                Way::Blocked => break,
                Way::There => return Some(next),
            }
            if state.standing && !jump {
                let gained = left.length() - across(next.feet).length();
                let stuck = gained < wish.length() * settings.speed * TICK * 0.1;
                let again = jumped && state.feet.distance(start.feet) < NEAR;
                if (stuck || !next.standing) && !again && settings.jump_height > 0.0 {
                    tries.push((state, true));
                }
                if stuck {
                    break;
                }
            }
            jump = false;
            state = next;
        }
    }
    None
}

/// Moves the player at `velocity`, free of gravity: colliding with `world`, or through everything
/// when it's `None`. At rest they stay put, even inside something solid.
pub fn fly(
    world: Option<&World>,
    settings: &Settings,
    state: State,
    velocity: Vec3,
    dt: f32,
) -> State {
    let motion = velocity * dt;
    let feet = match world {
        Some(world) if motion != Vec3::ZERO => {
            let body = Body { world, settings };
            body.slide(body.push_out(state.feet), motion, Climb::Any)
        }
        _ => state.feet + motion,
    };
    State {
        feet,
        velocity,
        standing: false,
        ..state
    }
}

fn fall(settings: &Settings, state: State, dt: f32) -> State {
    let velocity = Vec3::Y * (state.velocity.y - settings.gravity * dt);
    State {
        feet: state.feet + velocity * dt,
        velocity,
        standing: false,
        ..state
    }
}

/// Which surfaces a slide may ride up.
#[derive(Clone, Copy, PartialEq)]
enum Climb {
    Any,
    Walkable,
    None,
}

struct Body<'a> {
    world: &'a World,
    settings: &'a Settings,
}

impl Body<'_> {
    fn advance(&self, state: State, input: Input, dt: f32) -> State {
        let mut feet = self.push_out(state.feet);
        let mut velocity = Vec3::new(input.wish.x, 0.0, input.wish.z) * self.settings.speed;
        let mut standing = state.standing;
        if standing && input.jump {
            velocity.y = self.settings.jump_speed();
            standing = false;
        } else if !standing {
            velocity.y = state.velocity.y - self.settings.gravity * dt;
        }

        let across = Vec3::new(velocity.x, 0.0, velocity.z) * dt;
        if across != Vec3::ZERO {
            feet = if standing {
                self.walk(feet, across)
            } else {
                self.slide(feet, across, Climb::Walkable)
            };
        }

        if standing {
            match self.ground(feet, self.settings.step_height) {
                Some((drop, _)) => feet.y -= drop,
                None => standing = false,
            }
        } else {
            let moved = self.slide(feet, Vec3::Y * velocity.y * dt, Climb::Any);
            let blocked = (moved.y - feet.y).abs() < (velocity.y * dt).abs() - SKIN;
            feet = moved;
            if velocity.y < 0.0 && self.ground(feet, SKIN).is_some() {
                standing = true;
            }
            if blocked {
                velocity.y = 0.0;
            }
        }
        if standing {
            velocity.y = 0.0;
        }

        State {
            feet,
            velocity,
            standing,
            ..state
        }
    }

    fn capsule(&self) -> Capsule {
        let s = self.settings;
        Capsule::new_y(s.height / 2.0 - s.radius, s.radius)
    }

    fn pose(&self, feet: Vec3) -> Pose {
        Pose::from_translation(feet + Vec3::Y * self.settings.height / 2.0)
    }

    fn walkable(&self, normal: Vector) -> bool {
        normal.y >= self.settings.max_slope.to_radians().cos()
    }

    /// Moves the body out of anything it overlaps, as when spawning inside a mesh.
    fn push_out(&self, mut feet: Vec3) -> Vec3 {
        for _ in 0..SLIDES {
            let deepest = self
                .world
                .solids()
                .filter_map(|solid| {
                    query::contact(
                        &Pose::IDENTITY,
                        solid,
                        &self.pose(feet),
                        &self.capsule(),
                        0.0,
                    )
                    .ok()
                    .flatten()
                })
                .min_by(|a, b| a.dist.total_cmp(&b.dist));
            match deepest {
                Some(c) if c.dist < 0.0 => feet += c.normal1 * (SKIN - c.dist),
                _ => break,
            }
        }
        feet
    }

    /// How far along `motion` the body moves before it would come within `SKIN` of something,
    /// and the surface normal there.
    fn cast(&self, feet: Vec3, motion: Vec3) -> (f32, Option<Vector>) {
        let length = motion.length();
        let options = ShapeCastOptions {
            max_time_of_impact: length + SKIN,
            stop_at_penetration: false,
            ..ShapeCastOptions::default()
        };
        let first = self
            .world
            .solids()
            .filter_map(|solid| {
                query::cast_shapes(
                    &Pose::IDENTITY,
                    Vec3::ZERO,
                    solid,
                    &self.pose(feet),
                    motion / length,
                    &self.capsule(),
                    options,
                )
                .ok()
                .flatten()
            })
            .min_by(|a, b| a.time_of_impact.total_cmp(&b.time_of_impact));
        match first {
            Some(hit) => ((hit.time_of_impact - SKIN).max(0.0), Some(hit.normal1)),
            _ => (length, None),
        }
    }

    /// Moves along `motion`, sliding along what it hits. Surfaces it may not climb act as vertical
    /// walls.
    fn slide(&self, mut feet: Vec3, mut motion: Vec3, climb: Climb) -> Vec3 {
        for _ in 0..SLIDES {
            let length = motion.length();
            if length < 1e-5 {
                break;
            }
            let (travel, normal) = self.cast(feet, motion);
            feet += motion / length * travel;
            let Some(mut normal) = normal else { break };
            if climb == Climb::None || climb == Climb::Walkable && !self.walkable(normal) {
                normal = Vec3::new(normal.x, 0.0, normal.z).normalize_or_zero();
            }
            let rest = motion * (1.0 - travel / length);
            motion = rest - normal * rest.dot(normal).min(0.0);
        }
        feet
    }

    /// Moves a standing body, stepping up ledges up to the step height.
    fn walk(&self, feet: Vec3, across: Vec3) -> Vec3 {
        let flat = self.slide(feet, across, Climb::Walkable);
        let gained = |to: Vec3| Vec3::new(to.x - feet.x, 0.0, to.z - feet.z).length();
        if gained(flat) > across.length() - 1e-4 {
            return flat;
        }
        let up = self.slide(feet, Vec3::Y * self.settings.step_height, Climb::Any);
        let over = self.slide(up, across, Climb::None);
        let Some((drop, support)) = self.ground(over, up.y - feet.y) else {
            return flat;
        };
        let stepped = over - Vec3::Y * drop;
        // The ledge's top, not where the rounded bottom rests on its edge, decides the height.
        if support > feet.y + self.settings.step_height + SKIN {
            return flat;
        }
        if gained(stepped) > gained(flat) + 1e-4 {
            stepped
        } else {
            flat
        }
    }

    /// How far down walkable ground is within `reach`, and the height of the highest walkable
    /// face under the body. The ground's own face decides whether it's walkable, not the contact
    /// on the capsule's rounded bottom, so standing partly over a platform's edge still counts.
    fn ground(&self, feet: Vec3, reach: f32) -> Option<(f32, f32)> {
        let (travel, normal) = self.cast(feet, -Vec3::Y * (reach + SKIN));
        normal?;
        let below = feet - Vec3::Y * travel;
        // A sphere resting on an edge hangs below the edge's top by up to its radius.
        let r = self.settings.radius;
        let probe = |x: f32, z: f32| {
            let ray = Ray::new(below + Vec3::new(x, r, z), -Vec3::Y);
            self.world
                .solids()
                .filter_map(|solid| {
                    solid.cast_ray_and_get_normal(&Pose::IDENTITY, &ray, r + SKIN * 3.0, false)
                })
                .min_by(|a, b| a.time_of_impact.total_cmp(&b.time_of_impact))
                .filter(|hit| self.walkable(hit.normal) || self.walkable(-hit.normal))
                .map(|hit| below.y + r - hit.time_of_impact)
        };
        let r = r * 0.9;
        let d = r * std::f32::consts::FRAC_1_SQRT_2;
        [
            (0.0, 0.0),
            (r, 0.0),
            (-r, 0.0),
            (0.0, r),
            (0.0, -r),
            (d, d),
            (d, -d),
            (-d, d),
            (-d, -d),
        ]
        .into_iter()
        .filter_map(|(x, z)| probe(x, z))
        .reduce(f32::max)
        .map(|support| (travel, support))
    }
}
