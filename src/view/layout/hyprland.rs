//! Focus of the window under Hyprland, through `hyprctl`, with a bounded wait.

/// Hyprland ignores the Wayland activation request of a background window: focus asked from the compositor
/// (Lua dispatcher syntax), in a thread, without a shell. Nothing outside Hyprland.
pub(super) fn raise_hyprland() {
    // One request at a time: repeated `Open` while hyprctl hangs do not pile up threads.
    static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_none() {
        return;
    }
    if BUSY.swap(true, std::sync::atomic::Ordering::AcqRel) {
        return;
    }
    let focus = format!("hl.dsp.focus({{ window = \"pid:{}\" }})", std::process::id());
    std::thread::spawn(move || {
        let null = std::process::Stdio::null;
        match std::process::Command::new("hyprctl").args(["dispatch", &focus]).stdin(null()).stdout(null()).stderr(null()).spawn() {
            Ok(mut child) => match wait_for(&mut child, HYPRCTL_WAIT) {
                Ok(Some(status)) if !status.success() => tracing::warn!("hyprctl focus: {status}"),
                Ok(Some(_)) => {}
                Ok(None) => {
                    tracing::warn!("hyprctl focus: timed out");
                    let _ = child.kill();
                    let _ = child.wait();
                }
                Err(error) => tracing::warn!("hyprctl focus: {error}"),
            },
            Err(error) => tracing::warn!("hyprctl focus: {error}"),
        }
        BUSY.store(false, std::sync::atomic::Ordering::Release);
    });
}

/// Longest wait for `hyprctl`: a hung compositor socket must not block the focus for good.
const HYPRCTL_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Exit status of `child` within `limit`; `None` once it has passed.
fn wait_for(child: &mut std::process::Child, limit: std::time::Duration) -> std::io::Result<Option<std::process::ExitStatus>> {
    let end = std::time::Instant::now() + limit;
    loop {
        if let Some(state) = child.try_wait()? {
            return Ok(Some(state));
        }
        if std::time::Instant::now() >= end {
            return Ok(None);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_for_bounds_a_hung_child() {
        let mut quick = std::process::Command::new("true").spawn().unwrap();
        assert!(wait_for(&mut quick, HYPRCTL_WAIT).unwrap().is_some_and(|status| status.success()));
        let mut hung = std::process::Command::new("sleep").arg("5").spawn().unwrap();
        let started = std::time::Instant::now();
        assert!(wait_for(&mut hung, std::time::Duration::from_millis(100)).unwrap().is_none());
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        hung.kill().unwrap();
        hung.wait().unwrap();
    }
}
