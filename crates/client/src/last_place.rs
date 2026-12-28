use std::io::ErrorKind;
use std::path::PathBuf;

use bevy::prelude::*;
use bevy::time::Real;
use place::Address;

use crate::places::{Arrived, Status, Travel, Traveling};
use crate::player::Player;
use crate::portals::Pose;
use crate::settings::{Home, replace};

/// Starts the app where the player last was, if they choose to in the settings.
pub struct LastPlacePlugin;

impl Plugin for LastPlacePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<LastPlace>()
            .add_systems(Update, go_home.after(Traveling))
            .add_systems(Last, keep);
    }
}

/// How often the place is written, in seconds.
const EVERY: f32 = 3.0;

#[derive(Resource, Default)]
pub struct LastPlace {
    /// `None` keeps nothing.
    file: Option<PathBuf>,
    pub on: bool,
    /// Where the app starts, until the player gets there or can't.
    start: Option<(Address, Pose)>,
    /// What the file has in it.
    written: String,
}

impl LastPlace {
    pub fn read(on: bool) -> Self {
        let file = crate::folders::config().map(|folder| folder.join("last_place.txt"));
        Self::read_from(file, on)
    }

    fn read_from(file: Option<PathBuf>, on: bool) -> Self {
        let text = file.as_ref().filter(|_| on).map(std::fs::read_to_string);
        let start = text.and_then(Result::ok).and_then(|text| parse(&text));
        LastPlace {
            file,
            on,
            start,
            written: String::new(),
        }
    }

    /// The address to start at, if there is one.
    pub fn address(&self) -> Option<String> {
        self.start.as_ref().map(|(address, _)| address.to_string())
    }

    /// For starting somewhere else.
    pub fn forget_start(&mut self) {
        self.start = None;
    }

    /// Where the player stood, if this arrival is the app starting there.
    pub fn arrive(&mut self, at: &Address) -> Option<Pose> {
        let (address, pose) = self.start.take()?;
        (address == *at).then_some(pose)
    }

    /// Turns it on or off. Off deletes the file.
    pub fn turn(&mut self, on: bool) {
        self.on = on;
        self.written.clear();
        if let Some(file) = self.file.as_ref().filter(|_| !on)
            && let Err(e) = std::fs::remove_file(file)
            && e.kind() != ErrorKind::NotFound
        {
            error!("couldn't delete {}: {e}", file.display());
        }
    }
}

/// Reads an address, a tab, and the feet's position and the yaw.
fn parse(text: &str) -> Option<(Address, Pose)> {
    let (address, numbers) = text.trim_end().split_once('\t')?;
    let numbers: Vec<f32> = (numbers.split(' '))
        .map(|n| n.parse().ok().filter(|n: &f32| n.is_finite()))
        .collect::<Option<_>>()?;
    let [x, y, z, yaw] = numbers[..] else {
        return None;
    };
    let pose = Pose {
        feet: Vec3::new(x, y, z),
        yaw,
        velocity: Vec3::ZERO,
    };
    Some((Address::parse(address).ok()?, pose))
}

/// Goes Home if the last place can't load.
fn go_home(
    status: Res<Status>,
    home: Res<Home>,
    mut last: ResMut<LastPlace>,
    mut travel: MessageWriter<Travel>,
) {
    if status.failed.is_some() && status.failed == last.address() {
        last.forget_start();
        travel.write(Travel::to(&home.0));
    }
}

/// Writes where the player is every few seconds, on arrival, and as the app closes.
fn keep(
    time: Res<Time<Real>>,
    mut since: Local<f32>,
    mut arrived: MessageReader<Arrived>,
    mut exits: MessageReader<AppExit>,
    status: Res<Status>,
    player: Single<&Player>,
    mut last: ResMut<LastPlace>,
) {
    *since += time.delta_secs();
    let now = arrived.read().count() + exits.read().count() > 0;
    let (Some(current), true) = (&status.current, last.on) else {
        return;
    };
    if !now && *since < EVERY {
        return;
    }
    *since = 0.0;
    let (feet, yaw) = (player.feet(), player.yaw());
    let text = format!(
        "{}\t{:.3} {:.3} {:.3} {yaw:.3}\n",
        current.address, feet.x, feet.y, feet.z
    );
    if text == last.written {
        return;
    }
    if let Some(file) = &last.file
        && let Err(e) = replace(file, &text)
    {
        error!("couldn't write {}: {e}", file.display());
    }
    last.written = text;
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::places::tests::{add_walking, app_with, current, example, run_until_loaded, travel};

    /// An app keeping its last place in `file`, started there if it's `on`.
    fn started(file: &Path, on: bool) -> App {
        let last = LastPlace::read_from(Some(file.into()), on);
        let mut app = app_with(|app| {
            add_walking(app);
            app.insert_resource(Home(example("ui-test")))
                .add_plugins(LastPlacePlugin);
        });
        if let Some(address) = last.address() {
            app.world_mut().write_message(Travel::to(address));
        }
        app.insert_resource(last);
        app
    }

    fn feet(app: &mut App) -> Vec3 {
        let mut players = app.world_mut().query::<&Player>();
        players.single(app.world()).unwrap().feet()
    }

    fn file(name: &str) -> PathBuf {
        let folder = format!("placefinder-last-{name}-{}", std::process::id());
        std::env::temp_dir().join(folder).join("last_place.txt")
    }

    #[test]
    fn the_app_starts_where_the_player_was_while_its_on() {
        let file = file("kept");
        let mut app = started(&file, true);
        travel(&mut app, &example("meadow"));
        let stood = {
            let mut players = app.world_mut().query::<(&mut Transform, &mut Player)>();
            let (mut transform, mut player) = players.single_mut(app.world_mut()).unwrap();
            let feet = player.feet() + Vec3::new(0.5, 0.0, 0.5);
            player.put(&mut transform, feet);
            feet
        };
        app.world_mut().write_message(AppExit::Success);
        app.update();

        let mut app = started(&file, true);
        run_until_loaded(&mut app, "the last place");
        assert_eq!(current(&app), example("meadow"));
        assert!(feet(&mut app).distance(stood) < 0.1);

        app.world_mut().resource_mut::<LastPlace>().turn(false);
        app.world_mut().write_message(AppExit::Success);
        app.update();
        assert!(!file.exists());
        std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_last_place_with_only_a_ui_counts_as_started_at() {
        let file = file("ui");
        replace(&file, &format!("{}\t0 0 0 0\n", example("ui-test"))).unwrap();
        let mut app = started(&file, true);
        run_until_loaded(&mut app, "the last place");
        assert_eq!(current(&app), example("ui-test"));
        // A failure to load it again would otherwise go Home.
        assert_eq!(app.world().resource::<LastPlace>().address(), None);
        std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_last_place_that_cant_load_goes_home() {
        let file = file("gone");
        replace(&file, &format!("{}\t0 0 0 0\n", example("nowhere"))).unwrap();
        let mut app = started(&file, true);
        for _ in 0..500 {
            app.update();
            if app.world().resource::<Status>().current.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(current(&app), example("ui-test"));
        std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }
}
