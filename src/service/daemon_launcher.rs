//! Start of the daemon by a window that cannot reach it. Tried in order, the first success wins: the systemd user
//! service, the dinit user service, a runit service supervised by a `runsvdir` of the user, and lastly a direct
//! launch detached from the window. A second daemon started by mistake stops at once (instance lock), so trying
//! one step too many is harmless.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

/// Service name, and binary name installed next to the window.
const SERVICE: &str = "bluez-messaged";

/// Longest wait for a service manager to answer.
const STEP_TIMEOUT: Duration = Duration::from_secs(5);

/// One way to start the daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Starter {
    Systemd,
    Dinit,
    /// Service directory that a `runsv` supervises or did supervise (`supervise/ok` stays after `runsv` stops: then
    /// `sv up` fails and the next step runs).
    Runit(PathBuf),
    Direct,
}

impl Starter {
    fn name(&self) -> &'static str {
        match self {
            Self::Systemd => "systemd",
            Self::Dinit => "dinit",
            Self::Runit(_) => "runit",
            Self::Direct => "direct launch",
        }
    }

    /// Service manager command; `None` for the direct launch.
    fn command(&self) -> Option<(&'static str, Vec<OsString>)> {
        let arguments = |list: &[&str]| list.iter().map(OsString::from).collect();
        match self {
            Self::Systemd => Some(("systemctl", arguments(&["--user", "start", "--no-block", "bluez-messaged.service"]))),
            // Run by a user, `dinitctl` addresses the user instance. Waits for the start (bounded by
            // [`STEP_TIMEOUT`]): a service that fails to start lets the next step run.
            Self::Dinit => Some(("dinitctl", arguments(&["start", SERVICE]))),
            Self::Runit(directory) => Some(("sv", vec![OsString::from("up"), directory.clone().into_os_string()])),
            Self::Direct => None,
        }
    }
}

/// Steps in their order: runit only with a supervised service directory.
fn steps(runit: Option<PathBuf>) -> Vec<Starter> {
    let mut list = vec![Starter::Systemd, Starter::Dinit];
    list.extend(runit.map(Starter::Runit));
    list.push(Starter::Direct);
    list
}

/// First `<dir>/bluez-messaged` holding `supervise/ok`, see [`Starter::Runit`].
fn runit_service(directories: &[PathBuf]) -> Option<PathBuf> {
    directories.iter().map(|directory| directory.join(SERVICE)).find(|service| service.join("supervise").join("ok").exists())
}

/// User service directories: `$SVDIR`, `~/.config/service` (turnstile), `~/service` (Void handbook).
fn runit_directories() -> Vec<PathBuf> {
    let absolute = |path: PathBuf| path.is_absolute().then_some(path);
    let mut list: Vec<PathBuf> = std::env::var_os("SVDIR").map(PathBuf::from).and_then(absolute).into_iter().collect();
    list.extend(crate::core::paths::config_directory().map(|directory| directory.join("service")));
    list.extend(std::env::var_os("HOME").map(PathBuf::from).and_then(absolute).map(|home| home.join("service")));
    list
}

/// Runs the steps until one succeeds; returns it, `None` if all failed.
async fn first_success(steps: Vec<Starter>, mut run: impl AsyncFnMut(&Starter) -> Result<(), String>) -> Option<Starter> {
    for step in steps {
        match run(&step).await {
            Ok(()) => {
                tracing::info!("bluez-messaged start requested through {}", step.name());
                return Some(step);
            }
            Err(error) => tracing::debug!("bluez-messaged start through {}: {error}", step.name()),
        }
    }
    tracing::warn!("bluez-messaged could not be started (systemd, dinit, runit, direct launch)");
    None
}

/// Starts the daemon without waiting for it: the client's periodic reconnection will find it.
pub async fn start_daemon() {
    first_success(steps(runit_service(&runit_directories())), run).await;
}

async fn run(step: &Starter) -> Result<(), String> {
    let Some((program, arguments)) = step.command() else { return spawn_direct() };
    let waiting = tokio::process::Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .status();
    match tokio::time::timeout(STEP_TIMEOUT, waiting).await {
        Err(_) => Err("timed out".into()),
        Ok(Ok(status)) if status.success() => Ok(()),
        Ok(Ok(status)) => Err(status.to_string()),
        Ok(Err(error)) => Err(format!("{program}: {error}")),
    }
}

/// Daemon next to the window, in a session of its own (closing the window or its terminal does not stop it), output
/// appended to [`daemon_log_path`](crate::core::config::daemon_log_path). Not awaited: the tokio runtime reaps it
/// if it exits while the window is open.
fn spawn_direct() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?.with_file_name(SERVICE);
    let (out, err) = match crate::core::config::daemon_log_path().map(|path| open_log(&path)) {
        Some(Ok(file)) => {
            let copy = file.try_clone().map_err(|error| error.to_string())?;
            (Stdio::from(file), Stdio::from(copy))
        }
        Some(Err(error)) => {
            tracing::debug!("bluez-messaged log: {error}");
            (Stdio::null(), Stdio::null())
        }
        None => (Stdio::null(), Stdio::null()),
    };
    let mut command = tokio::process::Command::new(&exe);
    // Working directory `/`: the daemon does not hold the window's directory (removable media).
    command.current_dir("/").stdin(Stdio::null()).stdout(out).stderr(err).env_remove(crate::service::ipc::OPEN_ENV);
    // SAFETY: `setsid` is async-signal-safe and touches no memory of the parent; it is the only call between
    // `fork` and `exec`.
    unsafe {
        command.pre_exec(|| if libc::setsid() == -1 { Err(std::io::Error::last_os_error()) } else { Ok(()) });
    }
    command.spawn().map(drop).map_err(|error| format!("{}: {error}", exe.display()))
}

/// Log file opened for appending, created 0600 (its directory too if missing); a symbolic link is refused.
fn open_log(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(directory) = path.parent() {
        std::fs::create_dir_all(directory)?;
    }
    std::fs::File::options().create(true).append(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the steps with a fake runner that succeeds only on `ok`; returns the steps tried and the winner.
    fn try_steps(steps: Vec<Starter>, ok: Option<&Starter>) -> (Vec<&'static str>, Option<Starter>) {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let mut tried = Vec::new();
        let won = rt.block_on(first_success(steps, async |step| {
            tried.push(step.name());
            if Some(step) == ok { Ok(()) } else { Err("failed".to_string()) }
        }));
        (tried, won)
    }

    #[test]
    fn systemd_success_stops_there() {
        let (tried, won) = try_steps(steps(None), Some(&Starter::Systemd));
        assert_eq!(tried, ["systemd"]);
        assert_eq!(won, Some(Starter::Systemd));
    }

    #[test]
    fn runit_after_systemd_and_dinit() {
        let directory = PathBuf::from("/x/bluez-messaged");
        let (tried, won) = try_steps(steps(Some(directory.clone())), Some(&Starter::Runit(directory.clone())));
        assert_eq!(tried, ["systemd", "dinit", "runit"]);
        assert_eq!(won, Some(Starter::Runit(directory)));
    }

    #[test]
    fn direct_launch_last() {
        let (tried, won) = try_steps(steps(None), Some(&Starter::Direct));
        assert_eq!(tried, ["systemd", "dinit", "direct launch"]);
        assert_eq!(won, Some(Starter::Direct));
    }

    #[test]
    fn all_failing_gives_none() {
        let (tried, won) = try_steps(steps(Some(PathBuf::from("/x"))), None);
        assert_eq!(tried, ["systemd", "dinit", "runit", "direct launch"]);
        assert_eq!(won, None);
    }

    #[test]
    fn runit_needs_a_supervised_directory() {
        let base = std::env::temp_dir().join(format!("bluez-message-runit-{}", std::process::id()));
        let (unsupervised, supervised) = (base.join("a"), base.join("b"));
        std::fs::create_dir_all(unsupervised.join(SERVICE)).unwrap();
        std::fs::create_dir_all(supervised.join(SERVICE).join("supervise")).unwrap();
        std::fs::write(supervised.join(SERVICE).join("supervise").join("ok"), b"").unwrap();
        let none = runit_service(std::slice::from_ref(&unsupervised));
        let found = runit_service(&[unsupervised, supervised.clone()]);
        std::fs::remove_dir_all(&base).unwrap();
        assert_eq!(none, None);
        assert_eq!(found, Some(supervised.join(SERVICE)));
        let (_, command) = Starter::Runit(supervised.join(SERVICE)).command().unwrap();
        assert_eq!(command, [OsString::from("up"), supervised.join(SERVICE).into_os_string()]);
    }
}
