//! Where the weapon-change step lives in a logic.dll, resolved by name through
//! Core's game-symbol catalog instead of looked up by build hash.
//!
//! Core finds the step and the animation-action helper it calls in the
//! original image. The plugin then checks the entry bytes the hook relocates,
//! so a build where either moved or changed shape resolves to an error and
//! nothing is hooked.
use defiance_sites::Image;
use std::ffi::CStr;

/// The catalog name of the weapon-change step, whose entry the plugin hooks.
pub(crate) const STEP: &CStr = c"weapon change step";
/// The catalog name of the animation action helper the step calls.
pub(crate) const HELPER: &CStr = c"animation action queue";

/// The step's entry, which the hook relocates.
const STEP_BYTES: &[u8] = &[
    0x40, 0x57, 0x48, 0x83, 0xec, 0x50, 0x48, 0x63, 0x81, 0x94, 0x00, 0x00, 0x00, 0x48, 0x8b, 0xf9,
    0x0f, 0x29, 0x7c, 0x24, 0x20, 0x0f, 0x28, 0xf9, 0x83, 0xf8, 0xff, 0x75, 0x17, 0xc7, 0x81, 0x90,
];
/// The helper's entry, whose handoff branch the repair re-enters through the
/// step.
const HELPER_BYTES: &[u8] = &[
    0x48, 0x89, 0x5c, 0x24, 0x08, 0x57, 0x48, 0x83, 0xec, 0x20, 0x48, 0x83, 0x79, 0x28, 0x00, 0x8b,
];

/// The rva of the weapon-change step, or why this build is not supported.
/// `step` and `helper` are the rvas Core resolved for [`STEP`] and [`HELPER`].
pub(crate) fn step(image: &Image, step: usize, helper: usize) -> Result<usize, String> {
    image.expect("weapon-change step", step, STEP_BYTES)?;
    image.expect("animation action helper", helper, HELPER_BYTES)?;
    Ok(step)
}

#[cfg(test)]
mod tests {
    use super::*;
    use defiance_core::sites::{reference, BUILDS};

    /// The step and helper rvas Core's catalog resolves, in [`BUILDS`] order.
    const TABLE: [(usize, usize); 10] = [
        (0x2c9e50, 0x2b45e0),
        (0x2c9ee0, 0x2b4670),
        (0x2d8500, 0x2c2860),
        (0x2d8590, 0x2c28f0),
        (0x2d8500, 0x2c2860),
        (0x2d8590, 0x2c28f0),
        (0x2d8f40, 0x2c31a0),
        (0x2d8fd0, 0x2c3230),
        (0x2d8f70, 0x2c31d0),
        (0x2d9000, 0x2c3260),
    ];

    /// The entry bytes are where the catalog puts the sites on every build in
    /// `bin/`, the December 2025 builds included.
    #[test]
    fn the_sites_check_out_on_every_build() {
        assert_eq!(TABLE.len(), BUILDS.len());
        for (build, (expected_step, expected_helper)) in BUILDS.iter().zip(TABLE) {
            let Some(mapped) = reference(build, "logic.dll") else {
                eprintln!("skipping {build}: no bin/{build}/logic.dll");
                continue;
            };
            let image = Image::mapped(&mapped);
            assert_eq!(
                step(&image, expected_step, expected_helper),
                Ok(expected_step),
                "{build}"
            );
        }
    }

    #[test]
    fn a_changed_entry_is_refused() {
        let Some(mapped) = reference(BUILDS[2], "logic.dll") else {
            return;
        };
        let (at, helper) = TABLE[2];
        let mut changed = mapped.image.clone();
        changed[at + 0x1f] ^= 1;
        let image = Image {
            image: &changed,
            base: mapped.base,
        };
        assert!(step(&image, at, helper).is_err());
    }
}
