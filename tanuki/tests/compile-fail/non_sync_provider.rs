use std::{cell::Cell, rc::Rc};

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
    on: Rc<Cell<bool>>,
}

impl lamp::Methods for Lamp {
    async fn set(&self, on: bool) {
        self.on.set(on);
    }
}

async fn provide(client: &Client, entity: &EntityId) {
    let _ = client
        .provide(entity, (lamp::Properties { on: false },), |_| Lamp {
            on: Rc::new(Cell::new(false)),
        })
        .await;
}

fn main() {}
