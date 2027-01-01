//! Downloads Claude Code and its adapter, for a computer without the adapter.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use super::claude;
use crate::folders;

/// The adapter's release. Its archive holds the adapter and a Claude Code that works with it.
const VERSION: &str = "0.120.1";
/// The oldest Claude Code it works with, its `minimumClaudeCodeVersion`.
pub const OLDEST_CLAUDE: [u32; 3] = [2, 1, 327];

/// The archive's name, its size in bytes and its SHA-256.
const ARCHIVE: Option<(&str, u64, &str)> = if cfg!(all(
    target_os = "linux",
    target_env = "gnu",
    target_arch = "x86_64"
)) {
    Some((
        "claude-agent-acp-linux-x64.tar.gz",
        244_064_373,
        "2822464cf5d98510b2e46c8dee2586e0947236dc78f5e28d3cd47ea698a2327f",
    ))
} else if cfg!(all(windows, target_arch = "x86_64")) {
    Some((
        "claude-agent-acp-windows-x64.zip",
        253_990_082,
        "feb1396b8a1d9db2b535350752d8f5529fd6f2da94f3d5b719b9f4b9e2522f6f",
    ))
} else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    Some((
        "claude-agent-acp-darwin-arm64.zip",
        226_018_613,
        "5321eed994dba4b8cdf382fd7f81440de799751b8db9a5229a03e4850a299aa8",
    ))
} else {
    None
};

/// What to download, and the folder to keep it in.
#[derive(Clone)]
pub struct Source {
    pub url: String,
    /// In bytes.
    pub size: u64,
    pub sha256: String,
    pub folder: PathBuf,
    /// How long the network may say nothing.
    pub patience: Duration,
}

/// `None` if there's no release for this system.
pub fn source() -> Option<Source> {
    let (name, size, sha256) = ARCHIVE?;
    let releases = "https://github.com/agentclientprotocol/claude-agent-acp/releases/download";
    Some(Source {
        url: format!("{releases}/v{VERSION}/{name}"),
        size,
        sha256: sha256.into(),
        folder: folder()?,
        patience: Duration::from_secs(30),
    })
}

fn folder() -> Option<PathBuf> {
    Some(folders::data()?.join("claude"))
}

/// The downloaded adapter, if it's there.
pub fn adapter() -> Option<PathBuf> {
    Some(adapter_in(&folder()?)).filter(|path| path.is_file())
}

fn adapter_in(folder: &Path) -> PathBuf {
    let name = format!("claude-agent-acp{}", std::env::consts::EXE_SUFFIX);
    folder.join(VERSION).join(name)
}

#[derive(Default)]
struct Progress {
    bytes: AtomicU64,
    unpacks: AtomicBool,
    cancelled: AtomicBool,
}

impl Progress {
    fn go_on(&self) -> io::Result<()> {
        match self.cancelled.load(Relaxed) {
            true => Err(io::Error::other("cancelled")),
            false => Ok(()),
        }
    }
}

/// A download on a thread of its own. Dropping it cancels it.
pub struct Install {
    progress: Arc<Progress>,
    thread: Option<JoinHandle<io::Result<()>>>,
}

impl Install {
    pub fn start(source: Source) -> Self {
        let progress = Arc::new(Progress::default());
        let shared = progress.clone();
        let thread = std::thread::spawn(move || {
            install(&source, &shared)?;
            claude::own();
            Ok(())
        });
        Install {
            progress,
            thread: Some(thread),
        }
    }

    /// How many bytes have come, or `None` once it unpacks them.
    pub fn bytes(&self) -> Option<u64> {
        let unpacks = self.progress.unpacks.load(Relaxed);
        (!unpacks).then(|| self.progress.bytes.load(Relaxed))
    }

    /// How it ended, if it has.
    pub fn poll(&mut self) -> Option<io::Result<()>> {
        let thread = self.thread.take_if(|thread| thread.is_finished())?;
        Some((thread.join()).unwrap_or_else(|_| Err(io::Error::other("the download crashed"))))
    }
}

impl Drop for Install {
    fn drop(&mut self) {
        self.progress.cancelled.store(true, Relaxed);
    }
}

fn install(source: &Source, progress: &Progress) -> io::Result<()> {
    // One that was cancelled may still wait for the network, so each has a folder of its own.
    static STARTED: AtomicU32 = AtomicU32::new(0);
    let id = STARTED.fetch_add(1, Relaxed);
    let name = format!("partial-{}-{id}", std::process::id());
    let partial = source.folder.join(&name);
    let lock_file = source.folder.join(name + ".lock");
    fs::create_dir_all(&source.folder)?;
    let lock = File::create(&lock_file)?;
    lock.try_lock()?;
    let ended = fetch(source, progress, &partial);
    _ = fs::remove_dir_all(&partial);
    drop(lock);
    _ = fs::remove_file(&lock_file);
    ended
}

fn fetch(source: &Source, progress: &Progress, partial: &Path) -> io::Result<()> {
    fs::create_dir_all(partial)?;
    let archive = partial.join("archive");
    let config = ureq::Agent::config_builder()
        .timeout_resolve(Some(source.patience))
        .timeout_connect(Some(source.patience))
        .timeout_per_read(Some(source.patience))
        .build();
    let response = ureq::Agent::new_with_config(config).get(&source.url).call();
    let mut from = response
        .map_err(io::Error::other)?
        .into_body()
        .into_reader();
    let mut file = File::create(&archive)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 1 << 16];
    loop {
        progress.go_on()?;
        let count = from.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        file.write_all(&buffer[..count])?;
        hash.update(&buffer[..count]);
        let bytes = progress.bytes.fetch_add(count as u64, Relaxed) + count as u64;
        if bytes > source.size {
            break;
        }
    }
    drop(file);
    let hash: String = (hash.finalize().iter())
        .map(|b| format!("{b:02x}"))
        .collect();
    if hash != source.sha256 {
        return Err(io::Error::other("the download is damaged"));
    }

    progress.unpacks.store(true, Relaxed);
    unpack(&archive, partial, progress)?;
    fs::remove_file(&archive)?;
    progress.go_on()?;
    let to = source.folder.join(VERSION);
    let start = Instant::now();
    // Another open Placefinder may have just installed it.
    while !adapter_in(&source.folder).is_file() {
        // One that lost its adapter would be in the way.
        _ = fs::remove_dir_all(&to);
        let Err(e) = fs::rename(partial, &to) else {
            break;
        };
        // On Windows, a virus scanner may still have the new files open.
        let held = cfg!(windows) && e.kind() == io::ErrorKind::PermissionDenied;
        if !held || start.elapsed() > Duration::from_secs(10) {
            return Err(e);
        }
        std::thread::sleep(Duration::from_millis(200));
        progress.go_on()?;
    }
    for other in fs::read_dir(&source.folder)?.flatten() {
        let name = other.file_name();
        if name != VERSION && !name.to_string_lossy().starts_with("partial-") {
            _ = fs::remove_dir_all(other.path());
        }
    }
    Ok(())
}

/// Unpacks with the system's `tar`, which on Windows and macOS opens zip files too.
fn unpack(archive: &Path, to: &Path, progress: &Progress) -> io::Result<()> {
    // Git's `tar`, which can't open them, may come first in the `PATH`.
    let tar = match std::env::var_os("SystemRoot") {
        Some(windows) if cfg!(windows) => Path::new(&windows).join("System32/tar.exe"),
        _ => "tar".into(),
    };
    let mut command = Command::new(tar);
    hide_console(&mut command);
    finish(command.arg("-xf").arg(archive).arg("-C").arg(to), progress)
}

/// Runs a command to its end, or until the install is cancelled.
fn finish(command: &mut Command, progress: &Progress) -> io::Result<()> {
    let mut child = (command.stdin(Stdio::null()))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    loop {
        if let Some(status) = child.try_wait()? {
            return match status.success() {
                true => Ok(()),
                false => Err(io::Error::other(format!("tar: {status}"))),
            };
        }
        if let Err(cancelled) = progress.go_on() {
            _ = child.kill();
            _ = child.wait();
            return Err(cancelled);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Without this, Windows opens a console window for a command.
pub fn hide_console(_command: &mut Command) {
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::os::windows::process::CommandExt::creation_flags(_command, CREATE_NO_WINDOW);
    }
}

/// Deletes what an install left when the app closed in the middle of it.
pub fn clean() {
    std::thread::spawn(|| {
        if let Some(folder) = folder() {
            clean_in(&folder);
        }
        if adapter().is_some() {
            claude::own();
        }
    });
}

fn clean_in(folder: &Path) {
    for file in fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = file.path();
        if path.extension().is_some_and(|end| end == "lock")
            // One that still runs, in another open Placefinder, holds its lock.
            && File::open(&path).is_ok_and(|lock| lock.try_lock().is_ok())
        {
            _ = fs::remove_dir_all(path.with_extension(""));
            _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
pub mod tests {
    use std::net::TcpListener;

    use std::sync::Mutex;

    use super::*;
    use crate::waiting::wait_for;

    /// How the server answers.
    #[derive(Clone, Copy)]
    pub enum Answers {
        Whole,
        /// Once nobody holds this.
        After(&'static Mutex<()>),
        Damaged,
        Missing,
        /// It sends half, and then nothing.
        Stalls,
    }

    /// An empty folder, and an archive with an adapter in it on a server on this computer.
    fn source(name: &str) -> Source {
        served(name, Answers::Whole)
    }

    pub fn served(name: &str, answers: Answers) -> Source {
        let name = format!("placefinder-install-{name}-{}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        let program = adapter_in(Path::new("")).file_name().unwrap().to_owned();
        fs::write(folder.join(&program), "the adapter").unwrap();
        let end = if cfg!(target_os = "linux") {
            "tar.gz"
        } else {
            "zip"
        };
        let archive = folder.join(format!("made.{end}"));
        let tar = match cfg!(windows) {
            true => "C:/Windows/System32/tar.exe",
            false => "tar",
        };
        let made = (Command::new(tar)
            .arg("-acf")
            .arg(&archive)
            .arg("-C")
            .arg(&folder))
        .arg(&program)
        .status();
        assert!(made.unwrap().success());
        let mut bytes = fs::read(&archive).unwrap();
        fs::remove_file(&archive).unwrap();
        fs::remove_file(folder.join(&program)).unwrap();

        let sha256 = Sha256::digest(&bytes);
        let source = |url| Source {
            url,
            size: bytes.len() as u64,
            sha256: sha256.iter().map(|b| format!("{b:02x}")).collect(),
            folder,
            patience: Duration::from_secs(if matches!(answers, Answers::Stalls) {
                1
            } else {
                120
            }),
        };
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let source = source(format!("http://{}/", server.local_addr().unwrap()));
        if matches!(answers, Answers::Damaged) {
            bytes[0] ^= 1;
        }
        std::thread::spawn(move || {
            let mut open = Vec::new();
            for mut stream in server.incoming().flatten() {
                _ = stream.read(&mut [0; 4096]);
                if let Answers::After(held) = answers {
                    drop(held.lock());
                }
                let status = match answers {
                    Answers::Missing => "404 Not Found",
                    _ => "200 OK",
                };
                let sent = match answers {
                    Answers::Stalls => &bytes[..bytes.len() / 2],
                    _ => &bytes,
                };
                let length = bytes.len();
                _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {length}\r\n\r\n"
                );
                _ = stream.write_all(sent);
                open.push(stream);
            }
        });
        source
    }

    fn wait(install: &mut Install) -> io::Result<()> {
        wait_for(|| install.poll())
    }

    fn files(folder: &Path) -> Vec<String> {
        let files = fs::read_dir(folder).unwrap().flatten();
        let mut names: Vec<_> = (files.map(|it| it.file_name().into_string().unwrap())).collect();
        names.sort();
        names
    }

    #[test]
    fn installs_the_adapter_and_deletes_older_ones() {
        let source = source("whole");
        fs::create_dir(source.folder.join("0.1.0")).unwrap();
        wait(&mut Install::start(source.clone())).unwrap();
        assert!(adapter_in(&source.folder).is_file());
        assert_eq!(files(&source.folder), [VERSION]);
        // Another open Placefinder gets there first.
        wait(&mut Install::start(source.clone())).unwrap();
        assert_eq!(files(&source.folder), [VERSION]);
        fs::remove_dir_all(source.folder).unwrap();
    }

    #[test]
    fn an_install_that_lost_its_adapter_is_replaced() {
        let source = source("lost");
        let broken = source.folder.join(VERSION);
        fs::create_dir(&broken).unwrap();
        fs::write(broken.join("claude"), "left").unwrap();
        wait(&mut Install::start(source.clone())).unwrap();
        assert!(adapter_in(&source.folder).is_file());
        assert!(!broken.join("claude").exists());
        fs::remove_dir_all(source.folder).unwrap();
    }

    #[test]
    fn a_failed_download_leaves_nothing_behind() {
        for (name, answers) in [
            ("damaged", Answers::Damaged),
            ("missing", Answers::Missing),
            ("stalls", Answers::Stalls),
        ] {
            let source = served(name, answers);
            assert!(wait(&mut Install::start(source.clone())).is_err(), "{name}");
            assert!(files(&source.folder).is_empty(), "{name}");
            fs::remove_dir_all(source.folder).unwrap();
        }
    }

    #[test]
    fn a_cancelled_install_installs_nothing() {
        let source = served("cancelled", Answers::Stalls);
        let mut install = Install::start(source.clone());
        install.progress.cancelled.store(true, Relaxed);
        assert!(wait(&mut install).is_err());
        assert!(files(&source.folder).is_empty());

        let progress = Progress::default();
        progress.cancelled.store(true, Relaxed);
        // It never ends by itself.
        #[cfg(unix)]
        assert!(finish(Command::new("sleep").arg("60"), &progress).is_err());
        fs::remove_dir_all(source.folder).unwrap();
    }

    #[test]
    fn what_a_closed_app_left_is_deleted_but_not_what_still_installs() {
        let folder = source("left").folder;
        for name in ["partial-1-0", "partial-2-0"] {
            fs::create_dir(folder.join(name)).unwrap();
            File::create(folder.join(name).with_extension("lock")).unwrap();
        }
        let lock = File::open(folder.join("partial-2-0.lock")).unwrap();
        lock.try_lock().unwrap();
        clean_in(&folder);
        assert_eq!(files(&folder), ["partial-2-0", "partial-2-0.lock"]);
        drop(lock);
        fs::remove_dir_all(folder).unwrap();
    }
}
