//! Microphone mute during a call, through `wpctl` (PipeWire).

use std::time::Duration;

use crate::core::error::Error;
use crate::model::state::{Effect, State};

const WPCTL_TIMEOUT: Duration = Duration::from_secs(3);

/// Microphone muted by the bubble: target node (the default source may change during a call) and previous state.
pub(crate) struct MicrophoneHold {
    node: String,
    was_muted: bool,
}

impl MicrophoneHold {
    pub(crate) async fn restore(self) {
        if let Err(error) = wpctl(&["set-mute", &self.node, if self.was_muted { "1" } else { "0" }]).await {
            tracing::warn!("microphone restore: {error}");
        }
    }
}

/// Call mute: mutes the default PipeWire source (the one feeding the call), not the iPhone.
pub(crate) async fn toggle_mute(state: &mut State, microphone: &mut Option<MicrophoneHold>) -> crate::core::error::Result<Vec<Effect>> {
    if state.call.is_idle() {
        return Err(Error::MicrophoneNoCall);
    }
    let on = !state.call.muted;
    if on {
        let node = if let Some(held) = microphone.as_ref() {
            held.node.clone()
        } else {
            let id = wpctl(&["inspect", "@DEFAULT_AUDIO_SOURCE@"]).await?;
            let node = id
                .strip_prefix("id ")
                .and_then(|rest| rest.split(',').next())
                .filter(|node_id| !node_id.is_empty() && node_id.bytes().all(|byte| byte.is_ascii_digit()))
                .ok_or(Error::MicrophoneNoSource)?
                .to_owned();
            let was_muted = wpctl(&["get-volume", &node]).await?.contains("[MUTED]");
            microphone.insert(MicrophoneHold { node, was_muted }).node.clone()
        };
        wpctl(&["set-mute", &node, "1"]).await?;
    } else if let Some(held) = microphone.take() {
        wpctl(&["set-mute", &held.node, "0"]).await?;
    }
    Ok(state.set_muted(on))
}

async fn wpctl(arguments: &[&str]) -> std::io::Result<String> {
    let run = tokio::process::Command::new("wpctl").args(arguments).kill_on_drop(true).output();
    let out = tokio::time::timeout(WPCTL_TIMEOUT, run)
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "wpctl"))??;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(std::io::Error::other(format!("wpctl {}: {}", arguments.first().copied().unwrap_or_default(), out.status)))
    }
}
