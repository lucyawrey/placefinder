//! Finds Claude Code and its adapter on this computer, and signs in to it.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use agent_client_protocol::{AcpAgent, AcpAgentConfig};
use rmcp::serde_json::{Value, from_reader};

use super::install::{self, OLDEST_CLAUDE};

/// In milliseconds.
const A_DAY: &str = "86400000";

/// How long a sign-in may take.
const PATIENCE: Duration = Duration::from_secs(5 * 60);

/// The adapter, `claude-agent-acp`, which runs Claude Code.
fn adapter() -> Option<PathBuf> {
    let named = std::env::var_os("PLACEFINDER_CLAUDE_AGENT");
    (named.map(PathBuf::from))
        .or_else(|| find("claude-agent-acp"))
        .or_else(install::adapter)
}

pub fn is_missing() -> bool {
    adapter().is_none()
}

/// The person's own Claude Code, unless it's too old for the downloaded adapter. Asking its version
/// can take a moment, so `install` does it first, on its own thread.
pub fn own() -> Option<&'static PathBuf> {
    static OWN: OnceLock<Option<PathBuf>> = OnceLock::new();
    OWN.get_or_init(|| find("claude").filter(|path| !is_old(path)))
        .as_ref()
}

fn is_old(claude: &Path) -> bool {
    let mut command = Command::new(claude);
    install::hide_console(&mut command);
    let Ok(said) = command.arg("--version").output() else {
        return true;
    };
    says_old(&String::from_utf8_lossy(&said.stdout))
}

/// Whether what it says, such as "2.1.358 (Claude Code)", is too old a version.
fn says_old(said: &str) -> bool {
    let version = said.split([' ', '.']).map_while(|part| part.parse().ok());
    version.take(3).collect::<Vec<u32>>() < OLDEST_CLAUDE.to_vec()
}

/// A program in the `PATH`, or in a folder that a `PATH` often lacks when an app wasn't started
/// from a terminal.
fn find(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let home = std::env::home_dir().unwrap_or_default();
    let usual = [
        home.join(".local/bin"),
        home.join("AppData/Roaming/npm"),
        "/opt/homebrew/bin".into(),
        "/usr/local/bin".into(),
    ];
    let endings: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd"]
    } else {
        &[""]
    };
    std::env::split_paths(&path)
        .chain(usual)
        .flat_map(|folder| endings.iter().map(move |end| (folder.clone(), end)))
        .map(|(folder, end)| folder.join(format!("{name}{end}")))
        .find(|path| path.is_file())
}

/// What the adapter at `path` needs in its environment.
fn environment(path: &Path) -> Vec<(&'static str, OsString)> {
    let mut environment = vec![
        // Claude Code would bill a key left in the environment before the plan the person signed
        // in to. It takes an empty one as none.
        ("ANTHROPIC_API_KEY", OsString::new()),
        // It gives up on a tool after a minute, but one that asks waits for the person.
        ("MCP_TOOL_TIMEOUT", A_DAY.into()),
        ("CLAUDE_CODE_MCP_TOOL_IDLE_TIMEOUT", A_DAY.into()),
    ];
    // Installed with npm, the adapter needs the Node beside it.
    let folders = std::env::var_os("PATH").unwrap_or_default();
    let folders = std::env::split_paths(&folders).chain(path.parent().map(Path::to_path_buf));
    if let Ok(folders) = std::env::join_paths(folders) {
        environment.push(("PATH", folders));
    }
    let claude = match install::adapter().as_deref() == Some(path) {
        true => own().cloned(),
        false => find("claude"),
    };
    if std::env::var_os("CLAUDE_CODE_EXECUTABLE").is_none()
        && let Some(claude) = claude
    {
        environment.push(("CLAUDE_CODE_EXECUTABLE", claude.into()));
    }
    environment
}

/// Claude Code through its adapter. `None` if the adapter isn't on this computer.
pub fn agent() -> Option<AcpAgent> {
    adapter().map(agent_at)
}

pub fn agent_at(path: PathBuf) -> AcpAgent {
    let environment = environment(&path)
        .into_iter()
        .filter_map(|(name, value)| Some((name, value.into_string().ok()?)));
    let config = AcpAgentConfig::new(&path).envs(environment);
    AcpAgent::new(config)
}

/// Starts one of Claude Code's own sign-in commands. `None` if it can't be.
pub fn auth(arguments: &[&str]) -> Option<Child> {
    let path = adapter()?;
    let mut command = Command::new(&path);
    install::hide_console(&mut command);
    command
        .envs(environment(&path))
        .args(["--cli", "auth"])
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

/// Whether a sign-in's browser would open on another computer than the person's.
pub fn is_remote() -> bool {
    ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"]
        .iter()
        .any(|name| std::env::var_os(name).is_some())
}

/// Whether the person is signed in to Claude Code. Its own commands say so and sign in, so
/// Placefinder never sees a password or token.
#[derive(Default)]
pub struct SignIn {
    /// `None` until Claude Code has said.
    signed_in: Option<bool>,
    status: Option<Child>,
    login: Option<(Child, Instant)>,
    logout: Option<Child>,
    /// Who is signed in and their plan, once Claude Code has said.
    pub account: Option<String>,
    /// Whether the last sign-in ended without one.
    pub failed: bool,
}

impl SignIn {
    pub fn needed(&self) -> bool {
        self.signed_in == Some(false)
    }

    /// Whether the person is signing in.
    pub fn waits(&self) -> bool {
        self.login.is_some()
    }

    pub fn signed_in(&self) -> bool {
        self.signed_in == Some(true)
    }

    /// Asks Claude Code again whether they are and as whom, unless it has said both.
    pub fn check(&mut self, auth: fn(&[&str]) -> Option<Child>) {
        let known = self.signed_in() && self.account.is_some();
        let busy = self.status.is_some() || self.login.is_some() || self.logout.is_some();
        if !known && !busy {
            self.status = auth(&["status"]);
        }
    }

    /// Claude Code refused to answer until they sign in.
    pub fn refused(&mut self) {
        self.signed_in = Some(false);
    }

    /// Signs out of Claude Code on the whole computer.
    pub fn leave(&mut self, auth: fn(&[&str]) -> Option<Child>) {
        self.logout = auth(&["logout"]);
    }

    /// Opens the browser to sign in to `account`, which is one of the command's options.
    pub fn start(&mut self, auth: fn(&[&str]) -> Option<Child>, account: &str) {
        self.cancel();
        self.login = auth(&["login", account]).map(|child| (child, Instant::now()));
        self.failed = self.login.is_none();
    }

    pub fn cancel(&mut self) {
        self.failed = false;
        if let Some((child, _)) = self.login.take() {
            end(child);
        }
    }

    /// Gives back whether the person just signed in or out.
    pub fn poll(&mut self) -> bool {
        if let Some(logout) = &mut self.logout {
            let Ok(Some(ended)) = logout.try_wait() else {
                return false;
            };
            self.logout = None;
            if ended.success() {
                (self.signed_in, self.account) = (Some(false), None);
            }
            return ended.success();
        }
        if let Some((child, began)) = &mut self.login {
            let ended = child.try_wait().ok().flatten();
            if ended.is_none() && began.elapsed() < PATIENCE {
                return false;
            }
            let done = ended.is_some_and(|status| status.success());
            self.cancel();
            self.failed = !done;
            if done {
                (self.signed_in, self.account) = (Some(true), None);
            }
            return done;
        }
        let Some(status) = &mut self.status else {
            return false;
        };
        if matches!(status.try_wait(), Ok(None)) {
            return false;
        }
        let said = self.status.take().and_then(|status| status.stdout);
        let said: Option<Value> = said.and_then(|said| from_reader(said).ok());
        // If it doesn't say, the first message will tell.
        let Some(said) = said else {
            return false;
        };
        let Some(now) = said["loggedIn"].as_bool() else {
            return false;
        };
        let parts = ["email", "subscriptionType"].map(|part| said[part].as_str());
        self.account = now.then(|| parts.into_iter().flatten().collect::<Vec<_>>().join(" · "));
        self.signed_in.replace(now) == Some(false) && now
    }
}

impl Drop for SignIn {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Ends a command and what it runs: the adapter passes a request to end on to Claude Code, but not
/// when it's killed.
fn end(mut child: Child) {
    let id = child.id().to_string();
    let mut ending = if cfg!(windows) {
        let mut ending = Command::new("taskkill");
        ending.args(["/F", "/T", "/PID", &id]);
        ending
    } else {
        let mut ending = Command::new("kill");
        ending.arg(&id);
        ending
    };
    if !matches!(child.try_wait(), Ok(Some(_))) && ending.output().is_ok() {
        _ = child.wait();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// Stands in for Claude Code's commands.
    fn run(script: &str) -> Option<Child> {
        (Command::new("sh").args(["-c", script]))
            .stdout(Stdio::piped())
            .spawn()
            .ok()
    }

    fn signed_out(arguments: &[&str]) -> Option<Child> {
        run(match arguments {
            ["status"] => "echo '{\"loggedIn\": false}'; exit 1",
            ["login", "--claudeai"] => "exit 0",
            ["login", "--console"] => "exit 1",
            _ => "sleep 60",
        })
    }

    fn settle(sign_in: &mut SignIn) -> bool {
        let start = Instant::now();
        while sign_in.status.is_some() || sign_in.login.is_some() || sign_in.logout.is_some() {
            if sign_in.poll() {
                return true;
            }
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    #[test]
    fn a_claude_code_the_adapter_doesnt_work_with_is_too_old() {
        let [major, minor, patch] = OLDEST_CLAUDE;
        let says =
            |major, minor, patch| says_old(&format!("{major}.{minor}.{patch} (Claude Code)\n"));
        assert!(!says(major, minor, patch) && !says(major, minor + 1, 0) && !says(major + 1, 0, 0));
        assert!(says(major, minor, patch - 1) && says(major - 1, minor + 1, patch));
        assert!(says_old("") && says_old("not a version"));
    }

    #[test]
    fn asks_to_sign_in_only_when_claude_code_says_nobody_is() {
        let mut sign_in = SignIn::default();
        assert!(!sign_in.needed());
        sign_in.check(|_| run("echo '{\"loggedIn\": true}'"));
        assert!(!settle(&mut sign_in) && !sign_in.needed());

        let mut sign_in = SignIn::default();
        sign_in.check(|_| run("echo nonsense"));
        assert!(!settle(&mut sign_in) && !sign_in.needed());

        sign_in.check(signed_out);
        assert!(!settle(&mut sign_in) && sign_in.needed());
        // They signed in with a terminal meanwhile.
        sign_in.check(|_| run("echo '{\"loggedIn\": true}'"));
        assert!(settle(&mut sign_in) && !sign_in.needed());
    }

    #[test]
    fn says_who_is_signed_in_until_they_sign_out() {
        let mut sign_in = SignIn::default();
        sign_in.check(|_| {
            run("echo '{\"loggedIn\": true, \"email\": \"a@b.c\", \"subscriptionType\": \"pro\"}'")
        });
        settle(&mut sign_in);
        assert_eq!(sign_in.account.as_deref(), Some("a@b.c · pro"));

        sign_in.leave(|_| run("exit 1"));
        assert!(!settle(&mut sign_in) && sign_in.signed_in());
        sign_in.leave(|_| run("exit 0"));
        assert!(settle(&mut sign_in) && sign_in.needed() && sign_in.account.is_none());
    }

    #[test]
    fn a_sign_in_can_fail_be_cancelled_and_succeed() {
        let mut sign_in = SignIn::default();
        sign_in.refused();
        sign_in.start(signed_out, "--console");
        assert!(!settle(&mut sign_in) && sign_in.needed() && sign_in.failed);

        sign_in.start(signed_out, "never ends");
        assert!(sign_in.waits() && !sign_in.failed && !sign_in.poll());
        sign_in.cancel();
        assert!(!sign_in.waits() && sign_in.needed() && !sign_in.failed);

        sign_in.start(signed_out, "--claudeai");
        assert!(settle(&mut sign_in) && !sign_in.needed());
    }
}
