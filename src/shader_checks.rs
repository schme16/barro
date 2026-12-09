//! Every shader read and checked on the processor as the app puts it together, so a shader that won't build is found by `cargo test` with no card
//! (a card test only finds it as every card test failing at once).

fn check(what: &str, src: &str) {
    let module = match naga::front::wgsl::parse_str(src) {
        Ok(m) => m,
        Err(e) => panic!("{what} doesn't read:\n{}", e.emit_to_string(src)),
    };
    if let Err(e) = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all()).validate(&module) {
        panic!("{what} doesn't hold together:\n{}", e.emit_to_string(src));
    }
}

#[test]
fn every_shader_reads_and_holds_together() {
    check("brush.wgsl", include_str!("shaders/brush.wgsl"));
    check("refpic.wgsl", include_str!("shaders/refpic.wgsl"));
    check("clay.wgsl", &format!("{}{}", crate::studio::wgsl(), include_str!("shaders/clay.wgsl")));
    check("trace.wgsl", &format!("{}{}", crate::studio::wgsl(), include_str!("shaders/trace.wgsl")));
}
