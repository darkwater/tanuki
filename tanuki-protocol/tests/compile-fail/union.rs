extern crate tanuki_protocol as tanuki;
use tanuki::Data;

#[derive(Data)]
union U {
    a: u8,
    b: u8,
}

fn main() {}
