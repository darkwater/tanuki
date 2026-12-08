extern crate tanuki_protocol as tanuki;
use tanuki::Data;

#[derive(Data)]
enum E {
    Pair(u8, u8),
}

fn main() {}
