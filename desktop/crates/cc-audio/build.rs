//! Baut den C++-Shim für WebRTC-APM und linkt dynamisch gegen das Systempaket
//! `webrtc-audio-processing-1` (pkg-config).

const LIB: &str = "webrtc-audio-processing-1";
const MIN_VERSION: &str = "1.3";

fn main() {
    println!("cargo:rerun-if-changed=shim/apm_shim.cc");
    // Erst nur Pfade und Defines holen: Die Link-Anweisungen müssen nach dem
    // statischen Shim kommen, sonst verwirft der Linker (--as-needed) die
    // Bibliothek, bevor der Shim sie braucht.
    let lib = pkg_config::Config::new()
        .atleast_version(MIN_VERSION)
        .cargo_metadata(false)
        .probe(LIB)
        .unwrap_or_else(|e| panic!("{LIB} (>= {MIN_VERSION}) per pkg-config nicht gefunden: {e}"));

    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++17")
        .file("shim/apm_shim.cc")
        .warnings(false);
    for path in &lib.include_paths {
        build.include(path);
    }
    for (name, value) in &lib.defines {
        build.define(name, value.as_deref());
    }
    build.compile("cc_apm_shim");

    pkg_config::Config::new()
        .atleast_version(MIN_VERSION)
        .probe(LIB)
        .unwrap_or_else(|e| panic!("{LIB}: {e}"));
}
