#[tanuki::interface("test.lamp")]
pub mod lamp {
    pub struct Properties {
        pub on: bool,
    }

    pub trait Methods {
        async fn set(&mut self, on: bool);
    }
}

fn main() {}
