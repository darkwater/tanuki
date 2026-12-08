extern crate tanuki_protocol as tanuki;
use tanuki::Data;

#[derive(Data)]
struct S {
    #[data(rename = "x")]
    a: u8,
}

#[derive(Data)]
#[data(default)]
struct T {
    a: u8,
}

fn main() {}
