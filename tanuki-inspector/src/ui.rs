//! The three columns: entities, the selected entity's interfaces, and the
//! selected instance's details. Reads the shared [`Model`] each frame.

use std::time::Duration;

use eframe::egui::{
    self, CentralPanel, CollapsingHeader, Color32, Panel, RichText, ScrollArea, TextEdit,
};
use jiff::{SignedDuration, Timestamp};
use tanuki::{Instance, InstanceKey, Provider, Value};

use crate::{
    link::{self, Shared},
    model::{Connection, Model, Selected, Selection},
};

/// Relative times ("3 min ago") need a tick to stay current.
const TICK: Duration = Duration::from_secs(1);

const ONLINE: Color32 = Color32::from_rgb(0x3c, 0xb3, 0x71);
const OFFLINE: Color32 = Color32::GRAY;
const PUSHED: Color32 = Color32::from_rgb(0x4a, 0x90, 0xe2);

pub struct App {
    model: Shared,
    url: String,
    selection: Selection,
    filter: String,
}

/// Roomier rows than egui's default (20 points high), easier to hit.
pub fn style(ctx: &egui::Context) {
    ctx.all_styles_mut(|style| style.spacing.interact_size.y = 24.0);
}

/// A selectable row spanning the available width, text on the left.
fn row(ui: &mut egui::Ui, selected: bool, text: &str) -> egui::Response {
    let width = ui.available_width();
    ui.add(
        egui::Button::selectable(selected, (text, egui::Atom::grow()))
            .min_size(egui::vec2(width, 0.0)),
    )
}

impl App {
    pub fn new(url: String, model: Shared) -> Self {
        Self {
            model,
            url,
            selection: Selection::default(),
            filter: String::new(),
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        ui.request_repaint_after(TICK);
        let Self {
            model,
            url,
            selection,
            filter,
        } = self;
        let mut reconnect = false;
        {
            let model = link::lock(model);
            top_bar(ui, &model, url, &mut reconnect);
            entities_column(ui, &model, selection, filter);
            interfaces_column(ui, &model, selection);
            details_pane(ui, &model, selection);
        }
        if reconnect {
            link::lock(model).restart();
            link::spawn(url.clone(), model.clone(), ui.ctx().clone());
        }
    }
}

fn top_bar(ui: &mut egui::Ui, model: &Model, url: &str, reconnect: &mut bool) {
    Panel::top("top").show(ui, |ui| {
        ui.horizontal(|ui| match &model.connection {
            Connection::Connecting => {
                ui.spinner();
                ui.label(format!("connecting to {url}"));
            }
            Connection::Live => {
                ui.colored_label(ONLINE, "connected");
                ui.label(url);
                ui.label(format!("({} instances)", model.instances.len()));
            }
            Connection::Ended(reason) => {
                ui.colored_label(egui::Color32::LIGHT_RED, format!("disconnected: {reason}"));
                ui.label(url);
                *reconnect = ui.button("Reconnect").clicked();
            }
        });
    });
}

fn entities_column(
    ui: &mut egui::Ui,
    model: &Model,
    selection: &mut Selection,
    filter: &mut String,
) {
    Panel::left("entities")
        .resizable(true)
        .default_size(220.0)
        .show(ui, |ui| {
            ui.heading("Entities");
            ui.add(TextEdit::singleline(filter).hint_text("filter"));
            ui.separator();
            ScrollArea::vertical().show(ui, |ui| {
                for entity in model.entities(filter) {
                    let selected = selection.entity() == Some(entity);
                    if row(ui, selected, entity.as_str()).clicked() {
                        selection.select_entity(entity.clone());
                    }
                }
            });
        });
}

fn interfaces_column(ui: &mut egui::Ui, model: &Model, selection: &mut Selection) {
    Panel::left("interfaces")
        .resizable(true)
        .default_size(240.0)
        .show(ui, |ui| {
            ui.heading("Interfaces");
            ui.separator();
            let Some(entity) = selection.entity().cloned() else {
                ui.weak("select an entity");
                return;
            };
            ScrollArea::vertical().show(ui, |ui| {
                let mut any = false;
                for (interface, instance) in model.interfaces(&entity) {
                    any = true;
                    ui.horizontal(|ui| {
                        provider_dot(ui, &instance.provider);
                        let selected = selection.interface() == Some(interface);
                        if row(ui, selected, interface.as_str()).clicked() {
                            selection.select_interface(interface.clone());
                        }
                    });
                }
                if !any {
                    ui.weak(format!("{entity} has no interfaces (any more)"));
                }
            });
        });
}

fn provider_color(provider: &Provider) -> Color32 {
    match provider {
        Provider::Online { .. } => ONLINE,
        Provider::Offline { .. } => OFFLINE,
        Provider::Pushed { .. } => PUSHED,
    }
}

fn provider_dot(ui: &mut egui::Ui, provider: &Provider) {
    let response = ui.label(RichText::new("\u{25cf}").color(provider_color(provider)));
    response.on_hover_text(describe_provider(provider));
}

fn describe_provider(provider: &Provider) -> String {
    match provider {
        Provider::Online { client, session } => format!("online: {client}, session {session}"),
        Provider::Offline { client, since } => {
            format!("offline since {since} ({}): {client}", ago(*since))
        }
        Provider::Pushed { client } => format!("pushed by {client}"),
    }
}

fn details_pane(ui: &mut egui::Ui, model: &Model, selection: &Selection) {
    CentralPanel::default().show(ui, |ui| match selection.lookup(model) {
        Selected::Nothing => {
            ui.weak("select an interface");
        }
        Selected::Absent(key) => {
            ui.heading(header(&key));
            ui.label(format!("{} has no {}.", key.entity, key.interface));
        }
        Selected::Instance(key, instance) => {
            ui.heading(header(&key));
            ScrollArea::vertical().show(ui, |ui| {
                provider_section(ui, instance);
                ui.separator();
                properties_section(ui, instance);
            });
        }
    });
}

fn header(key: &InstanceKey) -> String {
    format!("{} on {}", key.interface, key.entity)
}

fn provider_section(ui: &mut egui::Ui, instance: &Instance) {
    ui.horizontal(|ui| {
        provider_dot(ui, &instance.provider);
        ui.label(describe_provider(&instance.provider));
    });
    ui.label(format!(
        "updated {} ({})",
        instance.updated_at,
        ago(instance.updated_at)
    ));
}

fn properties_section(ui: &mut egui::Ui, instance: &Instance) {
    ui.strong("Properties");
    match children(&instance.properties) {
        Some(children) => {
            for (name, value) in &children {
                value_tree(ui, name, value, 1);
            }
        }
        None => {
            ui.label(scalar_text(&instance.properties));
        }
    }
}

/// The named children of a map or list; `None` for anything else.
fn children(value: &Value) -> Option<Vec<(String, &Value)>> {
    match value {
        Value::Map(map) => Some(
            map.iter()
                .map(|(key, value)| (key.clone(), value))
                .collect(),
        ),
        Value::List(list) => Some(
            list.iter()
                .enumerate()
                .map(|(index, value)| (index.to_string(), value))
                .collect(),
        ),
        _ => None,
    }
}

/// Maps and lists collapse (the first levels start open); the rest is one line.
fn value_tree(ui: &mut egui::Ui, name: &str, value: &Value, depth: usize) {
    match children(value) {
        Some(children) => {
            let kind = if matches!(value, Value::Map(_)) {
                "map"
            } else {
                "list"
            };
            CollapsingHeader::new(format!("{name}  ({kind}, {})", children.len()))
                .id_salt(name)
                .default_open(depth < 2)
                .show(ui, |ui| {
                    for (name, value) in &children {
                        value_tree(ui, name, value, depth + 1);
                    }
                });
        }
        None => {
            ui.horizontal(|ui| {
                ui.label(RichText::new(name).strong());
                ui.label(scalar_text(value));
            });
        }
    }
}

fn scalar_text(value: &Value) -> RichText {
    let (text, color) = match value {
        Value::Null => ("null".to_owned(), Color32::GRAY),
        Value::Bool(bool) => (bool.to_string(), Color32::from_rgb(0xd1, 0x8a, 0x3b)),
        Value::Int(int) => (int.to_string(), Color32::from_rgb(0x4a, 0x90, 0xe2)),
        Value::Float(float) => (float.to_string(), Color32::from_rgb(0x4a, 0x90, 0xe2)),
        Value::String(string) => (format!("{string:?}"), Color32::from_rgb(0x3c, 0xb3, 0x71)),
        Value::Bytes(bytes) => (bytes_summary(bytes), Color32::GRAY),
        Value::Timestamp(timestamp) => (
            format!("{timestamp} ({})", ago(*timestamp)),
            Color32::from_rgb(0xb0, 0x6c, 0xd6),
        ),
        Value::Duration(duration) => (format!("{duration:#}"), Color32::from_rgb(0xb0, 0x6c, 0xd6)),
        // Containers go through `value_tree`.
        Value::Map(_) | Value::List(_) => (String::new(), Color32::GRAY),
    };
    RichText::new(text).color(color).monospace()
}

/// Bytes as their length and a short hex preview.
fn bytes_summary(bytes: &[u8]) -> String {
    const PREVIEW: usize = 16;
    let mut text = format!("{} bytes:", bytes.len());
    for byte in bytes.iter().take(PREVIEW) {
        text.push_str(&format!(" {byte:02x}"));
    }
    if bytes.len() > PREVIEW {
        text.push_str(" ...");
    }
    text
}

/// "3 min ago" relative to now.
fn ago(timestamp: Timestamp) -> String {
    relative(Timestamp::now().duration_since(timestamp))
}

fn relative(elapsed: SignedDuration) -> String {
    let seconds = elapsed.as_secs();
    let (count, unit) = match seconds.unsigned_abs() {
        0..=1 => return "just now".to_owned(),
        s @ 2..=59 => (s, "s"),
        s @ 60..=3599 => (s / 60, "min"),
        s @ 3600..=86_399 => (s / 3600, "h"),
        s => (s / 86_400, "d"),
    };
    if seconds < 0 {
        format!("in {count} {unit}")
    } else {
        format!("{count} {unit} ago")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_times_use_the_largest_sensible_unit() {
        let secs = SignedDuration::from_secs;
        assert_eq!(relative(secs(0)), "just now");
        assert_eq!(relative(secs(45)), "45 s ago");
        assert_eq!(relative(secs(180)), "3 min ago");
        assert_eq!(relative(secs(7200)), "2 h ago");
        assert_eq!(relative(secs(3 * 86_400)), "3 d ago");
        assert_eq!(relative(secs(-120)), "in 2 min");
    }

    #[test]
    fn bytes_show_length_and_a_short_preview() {
        assert_eq!(bytes_summary(&[]), "0 bytes:");
        assert_eq!(bytes_summary(&[1, 0xab]), "2 bytes: 01 ab");
        let long = [0u8; 20];
        assert!(bytes_summary(&long).ends_with(" ..."));
        assert!(bytes_summary(&long).starts_with("20 bytes: 00"));
    }
}
