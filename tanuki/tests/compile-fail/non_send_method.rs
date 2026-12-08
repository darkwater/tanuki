use std::sync::{Arc, Mutex};

use tanuki::{Client, EntityId};

#[tanuki::interface("test.lamp")]
pub mod lamp {
    pub struct Properties {
        pub on: bool,
    }

    pub trait Methods {
        async fn set(&self, on: bool);
    }
}

struct Lamp {
    state: Mutex<bool>,
}

async fn flush() {}

impl lamp::Methods for Lamp {
    async fn set(&self, on: bool) {
        // A std guard held across an `.await` makes the future non-`Send`.
        let mut state = self.state.lock().unwrap();
        flush().await;
        *state = on;
    }
}

async fn provide(client: &Client, entity: &EntityId) {
    let _: Result<Arc<Lamp>, _> = client
        .provide(entity, (lamp::Properties { on: false },), |_| Lamp {
            state: Mutex::new(false),
        })
        .await;
}

fn main() {}
