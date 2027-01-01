use motor::{
    Input, Settings, Solid, State, Vec3, Way, World, fly, path, shift, spawn, stand, step, walk_to,
};
use parry3d::glamx::Quat;

const DT: f32 = 1.0 / 64.0;

/// Triangles for a test world. Floors are split into many triangles, so walking crosses seams.
#[derive(Default)]
struct Shapes {
    vertices: Vec<Vec3>,
    triangles: Vec<[u32; 3]>,
}

impl Shapes {
    fn quad(&mut self, corners: [Vec3; 4]) {
        let first = self.vertices.len() as u32;
        self.vertices.extend(corners);
        self.triangles
            .extend([[first, first + 1, first + 2], [first, first + 2, first + 3]]);
    }

    /// A level floor at `y` from (-size, -size) to (size, size), in 1 m tiles.
    fn floor(mut self, y: f32, size: i32) -> Self {
        for x in -size..size {
            for z in -size..size {
                let (x, z) = (x as f32, z as f32);
                self.quad([
                    Vec3::new(x, y, z),
                    Vec3::new(x, y, z + 1.0),
                    Vec3::new(x + 1.0, y, z + 1.0),
                    Vec3::new(x + 1.0, y, z),
                ]);
            }
        }
        self
    }

    fn cuboid(mut self, center: Vec3, half: Vec3, rotation: Quat) -> Self {
        let corner = |x: f32, y: f32, z: f32| center + rotation * (half * Vec3::new(x, y, z));
        for (axis, sign) in [
            (0, 1.0),
            (0, -1.0),
            (1, 1.0),
            (1, -1.0),
            (2, 1.0),
            (2, -1.0),
        ] {
            let face = |a: f32, b: f32| {
                let mut p = [0.0; 3];
                p[axis] = sign;
                p[(axis + 1) % 3] = a;
                p[(axis + 2) % 3] = b;
                corner(p[0], p[1], p[2])
            };
            self.quad([
                face(-1.0, -1.0),
                face(1.0, -1.0),
                face(1.0, 1.0),
                face(-1.0, 1.0),
            ]);
        }
        self
    }

    fn block(self, min: Vec3, max: Vec3) -> Self {
        self.cuboid((min + max) / 2.0, (max - min) / 2.0, Quat::IDENTITY)
    }

    fn solid(self) -> Solid {
        Solid {
            points: self.vertices,
            triangles: self.triangles,
            exact: false,
        }
    }

    fn world(self) -> World {
        World::new([self.solid()])
    }
}

/// Stands the player at `feet`, then walks toward `wish` for `seconds`.
fn walk(world: &World, feet: Vec3, wish: Vec3, seconds: f32) -> State {
    let settings = Settings::default();
    let mut state = settle(world, State::at(feet));
    let input = Input {
        wish: wish.normalize_or_zero(),
        jump: false,
    };
    for _ in 0..(seconds / DT) as usize {
        state = step(world, &settings, state, input, DT);
    }
    state
}

fn settle(world: &World, mut state: State) -> State {
    for _ in 0..64 {
        state = step(world, &Settings::default(), state, Input::default(), DT);
    }
    state
}

fn ramp(degrees: f32) -> World {
    // A long slab tilted up toward -z, starting at the floor near z = 0.
    let rotation = Quat::from_rotation_x(degrees.to_radians());
    let center = rotation * Vec3::new(0.0, -0.5, -5.0);
    Shapes::default()
        .floor(0.0, 8)
        .cuboid(center, Vec3::new(2.0, 0.5, 5.0), rotation)
        .world()
}

#[test]
fn stands_on_a_floor_of_many_triangles() {
    let world = Shapes::default().floor(0.0, 4).world();
    let state = settle(&world, State::at(Vec3::new(0.5, 1.0, 0.5)));
    assert!(state.standing, "{state:?}");
    assert!(state.feet.y.abs() < 0.05, "{state:?}");
}

#[test]
fn walks_across_seams_at_full_speed() {
    let world = Shapes::default().floor(0.0, 6).world();
    let state = walk(&world, Vec3::new(0.1, 0.0, 0.3), Vec3::X, 1.0);
    assert!(state.feet.x > 3.9, "{state:?}");
    assert!(state.feet.y.abs() < 0.05, "{state:?}");
}

#[test]
fn walks_up_a_gentle_ramp() {
    let state = walk(&ramp(20.0), Vec3::new(0.0, 0.0, 1.0), -Vec3::Z, 2.0);
    assert!(state.feet.y > 1.0, "{state:?}");
    assert!(state.standing, "{state:?}");
}

#[test]
fn is_stopped_by_a_ramp_too_steep_to_walk() {
    let state = walk(&ramp(70.0), Vec3::new(0.0, 0.0, 1.0), -Vec3::Z, 2.0);
    assert!(state.feet.y < 0.4, "{state:?}");
}

#[test]
fn cannot_climb_a_too_steep_ramp_by_jumping_into_it() {
    let world = ramp(62.0);
    let settings = Settings::default();
    let mut state = settle(&world, State::at(Vec3::new(0.0, 0.0, 1.0)));
    let mut input = Input {
        wish: -Vec3::Z,
        jump: true,
    };
    let mut peak: f32 = 0.0;
    for _ in 0..64 * 5 {
        state = step(&world, &settings, state, input, DT);
        input.jump = false;
        peak = peak.max(state.feet.y);
    }
    assert!(peak < settings.jump_height + 0.1, "{peak}");
}

#[test]
fn climbs_a_step_under_the_step_height_but_not_over_it() {
    let low = Shapes::default()
        .floor(0.0, 6)
        .block(Vec3::new(1.0, 0.0, -3.0), Vec3::new(4.0, 0.3, 3.0))
        .world();
    let state = walk(&low, Vec3::ZERO, Vec3::X, 0.6);
    assert!(
        state.feet.x > 2.0 && (state.feet.y - 0.3).abs() < 0.05,
        "{state:?}"
    );

    let high = Shapes::default()
        .floor(0.0, 6)
        .block(Vec3::new(1.0, 0.0, -3.0), Vec3::new(4.0, 0.5, 3.0))
        .world();
    let state = walk(&high, Vec3::ZERO, Vec3::X, 1.5);
    assert!(state.feet.x < 0.75 && state.feet.y < 0.05, "{state:?}");
}

#[test]
fn slides_along_a_wall_hit_at_an_angle() {
    let world = Shapes::default()
        .floor(0.0, 6)
        .block(Vec3::new(1.0, 0.0, -6.0), Vec3::new(2.0, 3.0, 6.0))
        .world();
    let state = walk(&world, Vec3::ZERO, Vec3::new(1.0, 0.0, 1.0), 1.0);
    assert!(state.feet.x < 0.75, "{state:?}");
    assert!(state.feet.z > 1.5, "{state:?}");
}

#[test]
fn a_shift_stops_at_a_wall() {
    let world = wall_at_x_one();
    let state = settle(&world, State::at(Vec3::ZERO));
    let state = shift(&world, &Settings::default(), state, Vec3::X * 2.0);
    assert!(state.feet.x > 0.6 && state.feet.x < 0.75, "{state:?}");
}

#[test]
fn a_path_climbs_a_ramp_and_ends_at_a_wall_or_where_the_ground_does() {
    let to = |world: &World, across| path(world, &Settings::default(), Vec3::ZERO, across);
    let up = to(&ramp(20.0), Vec3::NEG_Z * 2.0).unwrap();
    assert!((up.z + 2.0).abs() < 0.05 && up.y > 0.6, "{up}");
    let wall = wall_at_x_one();
    assert!(to(&wall, Vec3::X * 0.6).is_some());
    assert_eq!(to(&wall, Vec3::X * 1.5), None);
    let small = Shapes::default().floor(0.0, 1).world();
    assert_eq!(to(&small, Vec3::X * 2.5), None);
}

#[test]
fn sees_how_far_a_point_is_behind_a_wall() {
    let world = wall_at_x_one();
    let eye = Vec3::new(0.0, 1.6, 0.0);
    assert_eq!(world.blocked(eye, Vec3::new(0.9, 1.6, 0.0)), 0.0);
    let depth = world.blocked(eye, Vec3::new(1.2, 1.6, 0.0));
    assert!((depth - 0.2).abs() < 1e-4, "{depth}");
}

#[test]
fn measures_how_far_a_view_is_from_a_wall() {
    let world = wall_at_x_one();
    let view = |x: f32| {
        let corner = |y: f32, z: f32| Vec3::new(x + 0.1, 1.6 + y, z);
        [
            Vec3::new(x, 1.6, 0.0),
            corner(-0.1, -0.1),
            corner(-0.1, 0.1),
            corner(0.1, -0.1),
            corner(0.1, 0.1),
        ]
    };
    let clearance = world.clearance(&view(0.5));
    assert!((clearance - 0.4).abs() < 1e-4, "{clearance}");
    assert_eq!(world.clearance(&view(0.95)), 0.0);
}

fn wall_at_x_one() -> World {
    Shapes::default()
        .floor(0.0, 6)
        .block(Vec3::new(1.0, 0.0, -6.0), Vec3::new(2.0, 3.0, 6.0))
        .world()
}

#[test]
fn passes_through_a_doorway_but_not_its_frame() {
    // A wall at x = 2 with a 1.2 m wide, 2.2 m tall opening around z = 0.
    let world = Shapes::default()
        .floor(0.0, 6)
        .block(Vec3::new(2.0, 0.0, -6.0), Vec3::new(2.2, 3.0, -0.6))
        .block(Vec3::new(2.0, 0.0, 0.6), Vec3::new(2.2, 3.0, 6.0))
        .block(Vec3::new(2.0, 2.2, -0.6), Vec3::new(2.2, 3.0, 0.6))
        .world();
    let through = walk(&world, Vec3::ZERO, Vec3::X, 1.5);
    assert!(through.feet.x > 3.0, "{through:?}");
    let frame = walk(&world, Vec3::new(0.0, 0.0, 1.5), Vec3::X, 1.5);
    assert!(frame.feet.x < 1.75, "{frame:?}");
}

#[test]
fn slides_around_a_rotated_box_instead_of_stopping_at_its_bounds() {
    // A 2 m box turned 45° about y: its world-aligned bounds reach x = 1.59 at every z.
    let world = Shapes::default()
        .floor(0.0, 6)
        .cuboid(
            Vec3::new(3.0, 1.0, 0.0),
            Vec3::ONE,
            Quat::from_rotation_y(45f32.to_radians()),
        )
        .world();
    let state = walk(&world, Vec3::new(0.0, 0.0, 1.0), Vec3::X, 2.0);
    assert!(state.feet.x > 3.0, "{state:?}");
}

#[test]
fn stands_still_partly_over_a_platform_edge() {
    let world = Shapes::default()
        .floor(0.0, 6)
        .block(Vec3::new(-2.0, 0.0, -2.0), Vec3::new(0.0, 1.0, 2.0))
        .world();
    let feet = Vec3::new(0.1, 1.0, 0.0);
    let state = settle(&world, State::at(feet));
    assert!(state.standing, "{state:?}");
    assert!((state.feet - feet).length() < 0.05, "{state:?}");
}

#[test]
fn stands_still_partly_over_a_platform_corner() {
    let world = Shapes::default()
        .floor(0.0, 6)
        .block(Vec3::new(-2.0, 0.0, -2.0), Vec3::new(0.0, 1.0, 0.0))
        .world();
    let feet = Vec3::new(0.07, 1.0, 0.07);
    let state = settle(&world, State::at(feet));
    assert!(state.standing, "{state:?}");
    assert!((state.feet - feet).length() < 0.05, "{state:?}");
}

#[test]
fn walks_around_inside_a_hollow_room() {
    let mut shapes = Shapes::default().floor(0.0, 6);
    // Walls and roof of a 6 m room, as one mesh's faces seen from inside.
    let corners = [(-3.0, -3.0), (3.0, -3.0), (3.0, 3.0), (-3.0, 3.0)];
    for i in 0..4 {
        let (ax, az) = corners[i];
        let (bx, bz) = corners[(i + 1) % 4];
        shapes.quad([
            Vec3::new(ax, 0.0, az),
            Vec3::new(bx, 0.0, bz),
            Vec3::new(bx, 3.0, bz),
            Vec3::new(ax, 3.0, az),
        ]);
    }
    let world = shapes.world();
    let state = walk(&world, Vec3::new(-1.0, 0.0, 0.0), Vec3::X, 2.0);
    assert!((state.feet.x - 2.7).abs() < 0.05, "{state:?}");
    let state = walk(&world, Vec3::new(0.0, 0.0, 1.0), -Vec3::Z, 2.0);
    assert!((state.feet.z + 2.7).abs() < 0.05, "{state:?}");
}

#[test]
fn jumps_about_the_jump_height_and_lands() {
    let world = Shapes::default().floor(0.0, 4).world();
    let settings = Settings::default();
    let mut state = settle(&world, State::at(Vec3::Y * 0.5));
    let jump = Input {
        jump: true,
        ..Input::default()
    };
    state = step(&world, &settings, state, jump, DT);
    let mut peak: f32 = 0.0;
    for _ in 0..128 {
        state = step(&world, &settings, state, Input::default(), DT);
        peak = peak.max(state.feet.y);
    }
    assert!((peak - settings.jump_height).abs() < 0.1, "{peak}");
    assert!(state.standing && state.feet.y.abs() < 0.05, "{state:?}");
}

#[test]
fn is_pushed_out_when_starting_inside_a_box() {
    let world = Shapes::default()
        .floor(0.0, 6)
        .block(Vec3::new(-0.5, 0.0, -0.5), Vec3::new(0.5, 0.4, 0.5))
        .world();
    let state = settle(&world, State::at(Vec3::new(0.0, 0.2, 0.0)));
    assert!(state.standing, "{state:?}");
    assert!(state.feet.y > 0.35, "{state:?}");
}

#[test]
fn spawns_on_top_of_a_solid_mesh_it_starts_inside() {
    let world = Shapes::default()
        .floor(0.0, 6)
        .block(Vec3::new(-3.0, 0.0, -3.0), Vec3::new(3.0, 2.0, 3.0))
        .world();
    let state = settle(&world, spawn(&world, Vec3::new(0.0, 0.5, 0.0)));
    assert!(
        state.standing && (state.feet.y - 2.0).abs() < 0.05,
        "{state:?}"
    );
}

#[test]
fn fits_on_the_ground_and_beside_a_box_but_not_in_it() {
    let world = Shapes::default()
        .floor(0.0, 10)
        .block(Vec3::new(2.0, 0.0, -3.0), Vec3::new(8.0, 6.0, 3.0))
        .world();
    let fits = |x| motor::fits(&world, &Settings::default(), Vec3::new(x, 0.01, 0.0));
    assert!(fits(0.0));
    assert!(fits(1.69));
    assert!(!fits(1.9), "partly in it");
    assert!(!fits(5.0), "deep in it");
}

#[test]
fn makes_room_on_what_now_stands_there_or_beside_it() {
    let floor = || Shapes::default().floor(0.0, 10);
    let feet = Vec3::new(0.0, 0.01, 0.0);
    let room = |before: Shapes, now: Shapes| {
        motor::make_room(
            &now.world(),
            Some(&before.world()),
            &Settings::default(),
            feet,
        )
    };
    let block = |from, to| floor().block(from, to);
    assert_eq!(room(floor(), floor()), Some(feet));
    let step = block(Vec3::new(-5.0, 0.0, -5.0), Vec3::new(5.0, 0.5, 5.0));
    assert!((room(floor(), step).unwrap().y - 0.5).abs() < 0.05);
    let wall = block(Vec3::new(0.2, 0.0, -5.0), Vec3::new(5.0, 9.0, 5.0));
    let beside = room(floor(), wall).unwrap();
    assert!(beside.x < -0.05 && beside.distance(feet) < 0.3, "{beside}");
    let hill = block(Vec3::new(-5.0, 0.0, -5.0), Vec3::new(5.0, 9.0, 5.0));
    assert_eq!(room(floor(), hill), None);
    // A ceiling that's only a surface, facing up, seems to have the player inside something.
    let under = || {
        let mut shapes = floor();
        shapes.quad([
            Vec3::new(-5.0, 4.0, -5.0),
            Vec3::new(-5.0, 4.0, 5.0),
            Vec3::new(5.0, 4.0, 5.0),
            Vec3::new(5.0, 4.0, -5.0),
        ]);
        shapes
    };
    assert_eq!(room(under(), under()), Some(feet));
}

#[test]
fn respawns_after_falling_past_the_depth() {
    let world = Shapes::default().floor(0.0, 1).world();
    let spawn = Vec3::new(5.0, 0.0, 5.0);
    let mut state = State::at(spawn);
    let mut respawned = false;
    for _ in 0..64 * 6 {
        let next = step(&world, &Settings::default(), state, Input::default(), DT);
        respawned |= next.feet.y > state.feet.y;
        state = next;
    }
    assert!(respawned, "{state:?}");
}

/// The floor plus one more mesh, as its own part of the world.
fn floor_and(solid: Solid) -> World {
    World::new([Shapes::default().floor(0.0, 4).solid(), solid])
}

#[test]
fn stands_on_the_rim_of_a_small_dense_bowl_and_in_an_exact_one() {
    // A hemisphere of 0.8 m radius, open at the top: its rim is 0.8 m up, its bottom on the floor.
    let (rings, segments) = (16, 32);
    let point = |ring: u32, segment: u32| {
        let theta = std::f32::consts::FRAC_PI_2 * ring as f32 / rings as f32;
        let phi = std::f32::consts::TAU * segment as f32 / segments as f32;
        Vec3::new(
            theta.sin() * phi.cos(),
            -theta.cos(),
            theta.sin() * phi.sin(),
        ) * 0.8
            + Vec3::new(0.0, 0.8, 0.0)
    };
    let mut points = Vec::new();
    let mut triangles = Vec::new();
    for ring in 0..rings {
        for segment in 0..segments {
            let first = points.len() as u32;
            points.extend([
                point(ring, segment),
                point(ring + 1, segment),
                point(ring + 1, segment + 1),
                point(ring, segment + 1),
            ]);
            triangles.extend([[first, first + 1, first + 2], [first, first + 2, first + 3]]);
        }
    }
    for (exact, height) in [(false, 0.8), (true, 0.0)] {
        let bowl = Solid {
            points: points.clone(),
            triangles: triangles.clone(),
            exact,
        };
        let state = settle(&floor_and(bowl), State::at(Vec3::new(0.0, 2.0, 0.0)));
        assert!((state.feet.y - height).abs() < 0.1, "{exact}: {state:?}");
    }
}

#[test]
fn stands_on_the_floor_beside_a_dense_mesh_collapsed_to_a_point() {
    let points = vec![Vec3::new(2.0, 0.5, 2.0); 300];
    let triangles = (0..100).map(|i| [i * 3, i * 3 + 1, i * 3 + 2]).collect();
    let point = Solid {
        points,
        triangles,
        exact: false,
    };
    let state = settle(&floor_and(point), State::at(Vec3::new(0.0, 1.0, 0.0)));
    assert!(state.standing && state.feet.y.abs() < 0.05, "{state:?}");
}

#[test]
fn a_player_put_on_the_ground_can_soon_jump_in_low_gravity() {
    let world = Shapes::default().floor(0.0, 3).world();
    let settings = Settings {
        gravity: 1.6,
        ..Settings::default()
    };
    let mut state = State::at(Vec3::ZERO);
    for _ in 0..4 {
        state = step(&world, &settings, state, Input::default(), DT);
    }
    let jump = Input {
        jump: true,
        ..Input::default()
    };
    state = step(&world, &settings, state, jump, DT);
    assert!(state.velocity.y > 1.0, "{state:?}");
}

/// Where a second of flying at `velocity` from `feet` ends.
fn flown(world: Option<&World>, feet: Vec3, velocity: Vec3) -> Vec3 {
    let mut state = State::at(feet);
    for _ in 0..64 {
        state = fly(world, &Settings::default(), state, velocity, DT);
    }
    state.feet
}

#[test]
fn flying_slides_along_walls_floors_and_ceilings() {
    let room = Shapes::default()
        .floor(0.0, 4)
        .block(Vec3::new(1.0, 0.0, -4.0), Vec3::new(1.2, 4.0, 4.0))
        .block(Vec3::new(-4.0, 3.0, -4.0), Vec3::new(4.0, 3.2, 4.0))
        .world();
    let from = Vec3::new(0.0, 0.5, 0.0);
    let along_wall = flown(Some(&room), from, Vec3::new(2.0, 0.0, 2.0));
    assert!(
        along_wall.distance(Vec3::new(0.7, 0.5, 2.0)) < 0.05,
        "{along_wall}"
    );
    let along_floor = flown(Some(&room), from, Vec3::new(0.0, -2.0, 2.0));
    assert!(
        along_floor.distance(Vec3::new(0.0, 0.0, 2.0)) < 0.05,
        "{along_floor}"
    );
    let along_ceiling = flown(Some(&room), from, Vec3::new(0.0, 2.0, 2.0));
    assert!(
        along_ceiling.distance(Vec3::new(0.0, 1.2, 2.0)) < 0.05,
        "{along_ceiling}"
    );
    assert_eq!(flown(Some(&room), from, Vec3::ZERO), from);
    let through = flown(None, from, Vec3::new(3.0, 3.0, 0.0));
    assert!(
        through.distance(Vec3::new(3.0, 3.5, 0.0)) < 0.01,
        "{through}"
    );
}

#[test]
fn stands_beside_a_wall_and_on_a_step_but_not_up_a_wall_or_through_a_thin_one() {
    let world = Shapes::default()
        .floor(0.0, 5)
        .block(Vec3::new(1.0, 0.0, -5.0), Vec3::new(1.05, 3.0, 5.0))
        .block(Vec3::new(-3.0, 0.0, -1.0), Vec3::new(-2.0, 1.0, 1.0))
        .world();
    let stands = |x: f32, y: f32| stand(&world, &Settings::default(), Vec3::new(x, y, 0.0));
    let near = |x: f32, y: f32| move |at: Vec3| at.distance(Vec3::new(x, y, 0.0)) < 0.05;
    assert!(stands(0.0, 0.0).is_some_and(near(0.0, 0.0)));
    assert!(stands(0.95, 0.0).is_some_and(near(0.69, 0.0)));
    assert!(stands(-2.5, 1.0).is_some_and(near(-2.5, 1.0)));
    assert_eq!(stands(1.0, 1.5), None);
}

#[test]
fn a_walk_jumps_what_it_can_and_stops_at_the_rest() {
    let gets_to = |world: World, to: Vec3, jump_height: f32| {
        let settings = Settings {
            jump_height,
            ..Settings::default()
        };
        let from = settle(&world, State::at(Vec3::ZERO));
        walk_to(&world, &settings, from, to, |_, _| Way::Clear).is_some()
    };
    let (low, high) = (Vec3::new(-2.0, -1.0, -2.0), Vec3::new(1.0, 0.0, 2.0));
    let gap = |width: f32| {
        let beyond = Vec3::new(1.0 + width, -1.0, -2.0);
        let world = Shapes::default().block(low, high);
        let world = world.block(beyond, beyond + Vec3::new(3.0, 1.0, 4.0));
        (world.world(), Vec3::new(2.0 + width, 0.0, 0.0))
    };
    let ledge = |height: f32| {
        let world = Shapes::default().floor(0.0, 5);
        let world = world.block(Vec3::new(1.0, 0.0, -2.0), Vec3::new(4.0, height, 2.0));
        (world.world(), Vec3::new(2.0, height, 0.0))
    };
    for ((world, to), jump_height, gets_there) in [
        (gap(1.5), 1.0, true),
        (gap(1.5), 0.0, false),
        (gap(5.0), 1.0, false),
        (ledge(0.3), 0.0, true),
        (ledge(0.8), 1.0, true),
        (ledge(0.8), 0.0, false),
        (ledge(1.5), 1.0, false),
    ] {
        assert_eq!(
            gets_to(world, to, jump_height),
            gets_there,
            "{to} {jump_height}"
        );
    }
}

#[test]
fn a_walk_drops_off_a_ledge_and_doesnt_get_back_up() {
    let world = Shapes::default()
        .floor(0.0, 5)
        .block(Vec3::new(-2.0, 0.0, -2.0), Vec3::new(1.0, 2.0, 2.0))
        .world();
    let settings = Settings::default();
    let (top, floor) = (Vec3::new(0.0, 2.0, 0.0), Vec3::new(3.0, 0.0, 0.0));
    let gets = |from, to| {
        let from = settle(&world, State::at(from));
        walk_to(&world, &settings, from, to, |_, _| Way::Clear).is_some()
    };
    assert!(gets(top, floor));
    assert!(!gets(floor, top));
}
