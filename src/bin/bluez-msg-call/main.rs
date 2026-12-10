//! `bluez-msg-call`: small window for the current call (duration, Mute, Hold, Hang up, second call),
//! drawn with the GUI components (`view::widget`).
//! Launched by `bluez-messaged` on answer, placed under the bar by a Hyprland rule (class `bluez-msg-call`),
//! it closes by itself at the end of the call.

use std::process::ExitCode;

use bluez_message::view::page::Popin;
use bluez_message::{translate, view};
use clap::Parser;
use eframe::egui;

/// Header 44 + card 48 + buttons 26, GUI margins.
const SIZE: [f32; 2] = [420.0, 150.0];

#[derive(Parser)]
#[command(about = "Ongoing call window (client of the bluez-messaged daemon)")]
struct Arguments {
    /// Show a fake call, without the daemon (rendering test).
    #[arg(long)]
    demo: bool,
}

fn main() -> ExitCode {
    bluez_message::core::log::initialize();
    bluez_message::core::support::process::forbid_core_dumps();
    let arguments = Arguments::parse();
    let viewport = egui::ViewportBuilder::default()
        .with_title(translate!("Call"))
        .with_app_id("bluez-msg-call")
        .with_inner_size(SIZE)
        .with_resizable(false)
        .with_decorations(false)
        .with_always_on_top();
    // Demo: no daemon, the buttons have no effect.
    view::run("bluez-msg-call", viewport, !arguments.demo, move |context| if arguments.demo { Popin::demo(context) } else { Popin::new(context) })
}
