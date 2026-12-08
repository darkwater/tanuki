//! The macro's compile errors. They live here, not in `tanuki-macros`, because
//! the generated code needs `::tanuki` to resolve.

#[test]
fn compile_fail() {
    let t = trybuild::TestCases::new();
    t.compile_fail("tests/compile-fail/*.rs");
}
