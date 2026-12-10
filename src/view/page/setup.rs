//! Setup wizard (right panel, like Settings): adapter, device (paired, search and pairing, or typed
//! address), iPhone settings, end. Opened while no device is configured, or from Settings > Devices.
//! The adapter and pairing belong to the daemon: each step sends commands, the display follows its events.

use crate::model::address::BluetoothAddress;
use crate::model::protocol::Command;
use crate::model::state::State;
use crate::translate;
use crate::view::theme::icons::Icon;
use crate::view::theme::{Palette, font, size};
use crate::view::widget;
use eframe::egui::{self, ScrollArea};

use crate::view::layout::LinkDots;

const STEPS: u8 = 4;

#[derive(Default)]
pub struct Wizard {
    /// 0-based step.
    step: u8,
    /// Address typed by hand.
    manual: String,
    /// Typed address rejected.
    bad: bool,
    /// Device chosen at step 2 (`None`: the configured one).
    chosen: Option<BluetoothAddress>,
    /// Pairing requested from here, awaiting its result.
    asked: Option<BluetoothAddress>,
}

impl Wizard {
    /// Rendering; returns the commands to send to the daemon and `true` if the wizard must close.
    pub fn show(&mut self, ui: &mut egui::Ui, palette: &Palette, state: &State) -> (Vec<Command>, bool) {
        let device = state.settings.as_ref().and_then(|settings| settings.device.as_ref());
        let rect = widget::header_with(ui, palette, Icon::Bluetooth, translate!("SETUP"), 60.0);
        // Without a configured device, there is nothing to go back to.
        let mut close = device.is_some() && widget::header_button(ui, palette, rect, Icon::Close).on_hover_text(translate!("Close")).clicked();
        widget::rule(ui, palette);
        ui.add_space(12.0);
        let mut commands = vec![];
        let title = match self.step {
            0 => translate!("Bluetooth adapter"),
            1 => translate!("Device"),
            2 => translate!("iPhone settings"),
            _ => translate!("Done"),
        };
        ui.label(widget::text(format!("{} · {title}", translate!("Step {0}/{1}", self.step + 1, STEPS)), font::SMALL, palette.muted()));
        ui.add_space(widget::GAP * 2.0);
        let nav_h = size::BUTTON_H + widget::GAP * 4.0;
        let ready = ScrollArea::vertical()
            .auto_shrink([false, false])
            .max_height((ui.available_height() - nav_h).max(0.0))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = widget::ROW_GAP;
                match self.step {
                    0 => adapter(ui, palette, state, &mut commands),
                    1 => self.device(ui, palette, state, device, &mut commands),
                    2 => iphone(ui, palette, state),
                    // Until the restarted daemon reports the device, closing would be refused.
                    _ if device.is_none() => {
                        widget::hint(ui, palette, translate!("Waiting for the daemon…"));
                        false
                    }
                    _ => {
                        widget::hint(ui, palette, translate!("Messages and calls of the iPhone now go through this PC."));
                        true
                    }
                }
            })
            .inner;
        ui.add_space(widget::GAP * 2.0);
        let (back, next) = ui
            .horizontal(|ui| {
                let back = self.step > 0 && widget::button(ui, palette, translate!("BACK"), widget::Tone::Neutral).clicked();
                let label = if self.step + 1 == STEPS { translate!("FINISH") } else { translate!("NEXT") };
                let next = ui.add_enabled_ui(ready, |ui| widget::button(ui, palette, label, widget::Tone::Accent)).inner.clicked();
                (back, next)
            })
            .inner;
        // Closing goes through `App::close_setup`, which sends `leave` itself.
        if back || next {
            commands.extend(self.leave(state));
        }
        if back {
            self.step -= 1;
        } else if next {
            if self.step == 1
                && let Some(address) = &self.chosen
                && device != Some(address)
            {
                // The daemon stores the device and restarts: the wizard waits for it at step 3. The
                // choice is kept (Back shows it); sending it again for the same device is a no-op.
                commands.push(Command::SetDevice { address: address.clone() });
            }
            if self.step + 1 == STEPS {
                close = true;
            } else {
                self.step += 1;
            }
        }
        (commands, close)
    }

    /// Commands to send when leaving the current step (or the wizard): the search and a pending
    /// confirmation only serve step 2. Stopping an idle search is harmless, so it is not checked
    /// (a search just asked may not be reported yet).
    pub fn leave(&self, state: &State) -> Vec<Command> {
        let mut commands = vec![];
        if self.step == 1 {
            commands.push(Command::Discover { on: false });
            if state.pairing.confirm.is_some() {
                commands.push(Command::Confirm { ok: false });
            }
        }
        commands
    }

    /// Step 2: paired devices, search and pairing, typed address. Ready once a device is chosen.
    fn device(&mut self, ui: &mut egui::Ui, palette: &Palette, state: &State, device: Option<&BluetoothAddress>, commands: &mut Vec<Command>) -> bool {
        let pairing = &state.pairing;
        // Pairing requested from here and successful: that device is chosen.
        if let (Some(address), Some((paired_address, Ok(())))) = (&self.asked, &pairing.paired)
            && address == paired_address
        {
            self.chosen = self.asked.take();
        }
        let chosen = self.chosen.clone().or_else(|| device.cloned());
        section(ui, palette, translate!("Paired devices"));
        let devices = state.settings.as_ref().map_or(&[][..], |settings| &settings.devices);
        // Chosen but in no list yet (just paired, typed by hand): shown so the choice is visible.
        let listed = |address: &BluetoothAddress| devices.iter().any(|paired| paired.address == *address) || pairing.found.iter().any(|found| found.address == *address && !found.paired);
        let extra = chosen.as_ref().filter(|address| !listed(address));
        if devices.is_empty() && extra.is_none() {
            widget::hint(ui, palette, translate!("No paired device"));
        }
        if let Some(address) = extra {
            let name = pairing.found.iter().find(|found| found.address == *address).map_or(address.as_str(), |found| found.name.as_str());
            widget::row(ui, palette, &row(name, "", true));
        }
        for paired in devices {
            let hint = if paired.connected { translate!("connected") } else { "" };
            if widget::row(ui, palette, &row(&paired.name, hint, chosen.as_ref() == Some(&paired.address))).clicked() {
                self.chosen = Some(paired.address.clone());
            }
        }

        // Removes the pairing from BlueZ too (the phone's own "forget" leaves a stale key on this side).
        if let Some(address) = chosen.as_ref().filter(|address| device != Some(*address) && devices.iter().any(|paired| paired.address == **address))
            && widget::button(ui, palette, translate!("UNPAIR"), widget::Tone::Danger).clicked()
        {
            commands.push(Command::Forget { address: address.clone() });
            self.chosen = None;
        }

        section(ui, palette, translate!("Nearby devices"));
        let searching = pairing.adapter.is_some_and(|adapter| adapter.discovering);
        ui.horizontal(|ui| {
            let label = if searching { translate!("STOP") } else { translate!("SEARCH") };
            if widget::button(ui, palette, label, widget::Tone::Accent).clicked() {
                commands.push(Command::Discover { on: !searching });
            }
            if searching {
                widget::hint(ui, palette, translate!("Searching… Make the iPhone visible: Settings > Bluetooth."));
            }
        });
        if let Some((address, passkey)) = &pairing.confirm {
            ui.add_space(widget::GAP);
            let name = pairing.found.iter().find(|found| found.address == *address).map_or(address.as_str(), |found| found.name.as_str());
            ui.label(widget::text(translate!("Does {0} show {1}?", name, format!("{passkey:06}")), font::LABEL, palette.foreground));
            ui.horizontal(|ui| {
                if widget::button(ui, palette, translate!("YES"), widget::Tone::Accent).clicked() {
                    commands.push(Command::Confirm { ok: true });
                }
                if widget::button(ui, palette, translate!("NO"), widget::Tone::Danger).clicked() {
                    commands.push(Command::Confirm { ok: false });
                }
            });
        } else if let (Some(address), Some((paired_address, Err(error)))) = (&self.asked, &pairing.paired)
            && address == paired_address
        {
            ui.label(widget::text(translate!("Pairing failed: {0}", error), font::BODY, palette.danger));
        }
        // Not paired yet, phones first.
        let mut near: Vec<_> = pairing.found.iter().filter(|found| !found.paired).collect();
        near.sort_by_key(|found| !found.phone);
        if searching && near.is_empty() {
            widget::hint(ui, palette, translate!("No device found yet"));
        }
        for found in near {
            let pending = self.asked.as_ref() == Some(&found.address) && pairing.paired.as_ref().is_none_or(|(paired_address, _)| *paired_address != found.address);
            let hint = if pending { translate!("pairing…") } else { translate!("pair") };
            if widget::row(ui, palette, &row(&found.name, hint, false)).clicked() && !pending {
                self.asked = Some(found.address.clone());
                commands.push(Command::Pair { address: found.address.clone() });
            }
        }

        section(ui, palette, translate!("Address typed by hand"));
        ui.spacing_mut().interact_size.y = size::FIELD_H;
        ui.horizontal(|ui| {
            let wid = ui.available_width() - size::BUTTON_W - ui.spacing().item_spacing.x;
            let response = ui.add(widget::field(&mut self.manual, "00:11:22:33:44:55").desired_width(wid.max(100.0)));
            if response.changed() {
                self.bad = false;
            }
            let enter = response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if widget::button(ui, palette, translate!("USE"), widget::Tone::Neutral).clicked() || enter {
                match self.manual.trim().parse::<BluetoothAddress>() {
                    Ok(address) => self.chosen = Some(address),
                    Err(_) => self.bad = true,
                }
            }
        });
        if self.bad {
            ui.label(widget::text(translate!("Invalid address"), font::BODY, palette.danger));
        }
        self.chosen.is_some() || device.is_some()
    }
}

/// Step 1: adapter present and powered.
fn adapter(ui: &mut egui::Ui, palette: &Palette, state: &State, commands: &mut Vec<Command>) -> bool {
    let Some(adapter) = state.pairing.adapter else {
        widget::hint(ui, palette, translate!("Waiting for the daemon…"));
        return false;
    };
    let (icon, label) = match (adapter.present, adapter.powered) {
        (false, _) => (Icon::BluetoothOff, translate!("No Bluetooth adapter found")),
        (true, false) => (Icon::BluetoothOff, translate!("Adapter off")),
        (true, true) => (Icon::Bluetooth, translate!("Adapter on")),
    };
    widget::row(ui, palette, &widget::Row { icon: Some(icon), label, subtitle: None, hint: "", badge: 0, selected: false, strong: adapter.powered });
    if adapter.present && !adapter.powered {
        ui.add_space(widget::GAP);
        if widget::button(ui, palette, translate!("TURN ON"), widget::Tone::Accent).clicked() {
            commands.push(Command::Powered { on: true });
        }
    }
    adapter.powered
}

/// Step 3: what to allow on the iPhone, with the matching links.
fn iphone(ui: &mut egui::Ui, palette: &Palette, state: &State) -> bool {
    widget::hint(ui, palette, translate!("On the iPhone: Settings > Bluetooth > (i) next to this PC, turn on Show Notifications and Sync Contacts."));
    ui.add_space(widget::GAP * 2.0);
    let LinkDots { hfp, map, pbap } = LinkDots::of(state);
    let rows = [
        (Icon::Phone, hfp, translate!("Calls (HFP)")),
        (Icon::MessageText, map, translate!("Messages (MAP)")),
        (Icon::Contacts, pbap, translate!("Contacts (PBAP)")),
    ];
    for (icon, link, label) in rows {
        ui.horizontal(|ui| {
            widget::status_dot(ui, palette, icon, link);
            ui.label(widget::text(label, font::BODY, palette.foreground));
        });
    }
    true
}

fn section(ui: &mut egui::Ui, palette: &Palette, title: &str) {
    ui.add_space(widget::GAP * 2.0);
    ui.label(widget::text(title, font::SMALL, palette.muted()));
    ui.add_space(widget::GAP);
}

fn row<'a>(label: &'a str, hint: &'a str, selected: bool) -> widget::Row<'a> {
    widget::Row { icon: Some(Icon::PhoneBluetooth), label, subtitle: None, hint, badge: 0, selected, strong: selected }
}
