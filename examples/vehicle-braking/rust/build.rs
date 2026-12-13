//! Copy the manifest beside the DLL so the pair can be installed together.
use std::{env, fs, path::PathBuf};

fn main() {
    let manifest = "defiance_example_vehicle_braking_rust.plugin.json";
    // Tell Cargo when to run this script again, even if the Rust code is unchanged.
    println!("cargo:rerun-if-changed={manifest}");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
    // OUT_DIR is <target>/<profile>/build/<package>/out, or, from Cargo 1.100,
    // <target>/<profile>/build/<package>/<hash>/out, including cross targets.
    // The profile directory, which receives the DLL, is the parent of `build`.
    let profile = out
        .ancestors()
        .find(|dir| dir.file_name().is_some_and(|name| name == "build"))
        .and_then(|build| build.parent())
        .expect("Cargo output directory");
    let destination = profile.join(manifest);
    // Also restore the copied manifest if someone deletes or edits it.
    println!("cargo:rerun-if-changed={}", destination.display());
    let source = fs::read(manifest).expect("read plugin manifest");
    // Avoid rewriting an identical file on every build.
    if fs::read(&destination).ok().as_deref() != Some(source.as_slice()) {
        fs::write(destination, source).expect("copy plugin manifest");
    }
}
