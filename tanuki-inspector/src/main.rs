//! The Tanuki inspector. Native: `cargo run -p tanuki-inspector [url]`. Web:
//! built with trunk, see `index.html`.

mod link;
mod model;
mod ui;

use std::sync::{Arc, Mutex};

use link::DEFAULT_URL;
use model::Model;

fn start(cc: &eframe::CreationContext<'_>, url: String) -> ui::App {
    ui::style(&cc.egui_ctx);
    let model = Arc::new(Mutex::new(Model::default()));
    link::spawn(url.clone(), model.clone(), cc.egui_ctx.clone());
    ui::App::new(url, model)
}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> eframe::Result {
    use tracing_subscriber::EnvFilter;

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();
    let url = std::env::args()
        .nth(1)
        .or_else(|| std::env::var("TANUKI_URL").ok())
        .unwrap_or_else(|| DEFAULT_URL.to_owned());
    eframe::run_native(
        "Tanuki inspector",
        eframe::NativeOptions::default(),
        Box::new(|cc| Ok(Box::new(start(cc, url)))),
    )
}

#[cfg(target_arch = "wasm32")]
fn main() {
    use eframe::wasm_bindgen::JsCast as _;

    tracing_wasm::set_as_global_default();
    wasm_bindgen_futures::spawn_local(async {
        let canvas = eframe::web_sys::window()
            .and_then(|window| window.document())
            .and_then(|document| document.get_element_by_id("tanuki_inspector"))
            .and_then(|element| {
                element
                    .dyn_into::<eframe::web_sys::HtmlCanvasElement>()
                    .ok()
            });
        let Some(canvas) = canvas else {
            tracing::error!("index.html has no canvas with the id tanuki_inspector");
            return;
        };
        let result = eframe::WebRunner::new()
            .start(
                canvas,
                eframe::WebOptions::default(),
                Box::new(|cc| Ok(Box::new(start(cc, DEFAULT_URL.to_owned())))),
            )
            .await;
        if let Err(error) = result {
            tracing::error!(?error, "couldn't start the inspector");
        }
    });
}
