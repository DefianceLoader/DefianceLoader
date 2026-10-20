//! Copy the manifest beside the DLL so the pair can be installed together.
use std::{env, fs, path::PathBuf};

fn main() {
    let manifest = "defiance_example_vehicle_braking_rust.plugin.json";
    // Tell Cargo when to run this script again, even if the Rust code is unchanged.
    println!("cargo:rerun-if-changed={manifest}");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
    // Cargo puts OUT_DIR under <target>/<profile>/build/<package>/out. Walking up
    // three directories reaches the profile directory that receives our DLL.
    let profile = out.ancestors().nth(3).expect("Cargo output directory");
    let destination = profile.join(manifest);
    // Also restore the copied manifest if someone deletes or edits it.
    println!("cargo:rerun-if-changed={}", destination.display());
    let source = fs::read(manifest).expect("read plugin manifest");
    // Avoid rewriting an identical file on every build.
    if fs::read(&destination).ok().as_deref() != Some(source.as_slice()) {
        fs::write(destination, source).expect("copy plugin manifest");
    }
}
