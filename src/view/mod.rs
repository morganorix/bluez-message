//! Common base of the egui windows (`bluez-message`, `bluez-msg-call`): theme, widgets and startup
//! (tokio runtime, palette, daemon IPC client).

pub mod layout;
pub mod page;
pub mod theme;
pub mod widget;

use std::process::ExitCode;
use std::sync::mpsc;
use std::time::Duration;

use eframe::egui;
use tokio::sync::mpsc as tokio_mpsc;

use crate::model::protocol::Command;
use crate::{core::config, service::ipc};

use theme::Palette;

/// What the window receives: initial palette, commands to the daemon, daemon events.
pub struct Client {
    pub palette: Palette,
    pub tx: tokio_mpsc::UnboundedSender<Command>,
    pub events: mpsc::Receiver<ipc::Link>,
}

/// Vulkan-only rendering if there is an adapter: eframe's default (Vulkan + GL) also loads
/// Mesa's GL driver and LLVM, about 110 MB for nothing. Without Vulkan, falls back to GL. `WGPU_BACKEND` keeps
/// priority.
fn wgpu_setup(rt: &tokio::runtime::Runtime) -> eframe::egui_wgpu::WgpuSetup {
    use eframe::egui_wgpu::{WgpuSetup, WgpuSetupCreateNew};
    use eframe::wgpu;
    let mut setup = WgpuSetupCreateNew::without_display_handle();
    if wgpu::Backends::from_env().is_none() {
        let probe = wgpu::Instance::new(wgpu::InstanceDescriptor { backends: wgpu::Backends::PRIMARY, ..wgpu::InstanceDescriptor::new_without_display_handle() });
        let primary = !rt.block_on(probe.enumerate_adapters(wgpu::Backends::PRIMARY)).is_empty();
        tracing::debug!(primary, "wgpu backends");
        if primary {
            setup.instance_descriptor.backends = wgpu::Backends::PRIMARY;
        }
    }
    WgpuSetup::CreateNew(setup)
}

/// Opens the `viewport` window and builds the app with `make`. With `connect`, the IPC client runs
/// on a tokio runtime and wakes the display on each event; without it (demo), commands have
/// no effect. Errors are prefixed with `bin`.
pub fn run<A, F>(bin: &str, viewport: egui::ViewportBuilder, connect: bool, make: F) -> ExitCode
where
    A: eframe::App + 'static,
    F: FnOnce(Client) -> A + 'static,
{
    let path = match config::socket_path() {
        Ok(path) => path,
        Err(error) => {
            eprintln!("{bin}: {error}");
            return ExitCode::FAILURE;
        }
    };
    // Single thread: the IPC client has only one connection to serve.
    let rt = match tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build() {
        Ok(rt) => rt,
        Err(error) => {
            eprintln!("{bin}: runtime: {error}");
            return ExitCode::FAILURE;
        }
    };
    let handle = rt.handle().clone();
    let palette = theme::colors_path().map_or_else(Palette::default, |colors| Palette::load(&colors));
    let app_name = viewport.app_id.clone().unwrap_or_else(|| bin.to_owned());
    let mut opts = eframe::NativeOptions { viewport, ..Default::default() };
    opts.wgpu_options.wgpu_setup = wgpu_setup(&rt);
    let outcome = eframe::run_native(
        &app_name,
        opts,
        Box::new(move |cc| {
            let ctx = cc.egui_ctx.clone();
            theme::apply(&ctx, &palette);
            let (event_tx, event_rx) = mpsc::channel();
            let (command_tx, command_rx) = tokio_mpsc::unbounded_channel();
            if connect {
                handle.spawn(ipc::client(path, command_rx, move |link| {
                    if event_tx.send(link).is_ok() {
                        ctx.request_repaint();
                    }
                }));
            }
            Ok(Box::new(make(Client { palette, tx: command_tx, events: event_rx })))
        }),
    );
    rt.shutdown_timeout(Duration::from_secs(1));
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{bin}: {error}");
            ExitCode::FAILURE
        }
    }
}
