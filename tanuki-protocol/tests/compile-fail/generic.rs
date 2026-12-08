extern crate tanuki_protocol as tanuki;
use tanuki::Data;

#[derive(Data)]
struct Wrapper<T> {
    inner: T,
}

fn main() {}
