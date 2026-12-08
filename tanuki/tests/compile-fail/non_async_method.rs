#[tanuki::interface("test.lamp")]
pub mod lamp {
    pub struct Properties {
        pub on: bool,
    }

    pub trait Methods {
        fn set(&self, on: bool);
    }
}

fn main() {}
