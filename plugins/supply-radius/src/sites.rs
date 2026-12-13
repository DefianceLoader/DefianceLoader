//! Where the supply code lives in a logic.dll, found by signature instead of
//! looked up by build hash.
//!
//! Each signature is the whole function (up to 512 bytes) with only rel32
//! branches and RIP displacements wildcarded, so the facet offsets
//! [`crate::native`] writes are fixed: a build that moved one does not match,
//! and nothing is hooked. The visuals also wildcard the three render-object
//! vtable slots they call through, which the plugin never touches and which
//! gog/2026-12-10 moved by 8. They resolve in the 2026 builds; the December
//! 2025 builds differ and are not supported.
use defiance_sites::{sig, Image, Signature};

/// Core's name for the cell lookup the native readers call.
pub(crate) const LOOKUP: &core::ffi::CStr = c"table cell lookup";
/// Where the lookup reads the row view's header: `[view + 0x58]` is a
/// `{ names, count }` pair of 0x20-byte strings, which [`crate::native`] reads
/// itself. Checked at this offset from the rva Core resolved for [`LOOKUP`].
const LOOKUP_HEADER: usize = 40;
const LOOKUP_HEADER_BYTES: &[u8] = &[
    0x48, 0x8b, 0x41, 0x58, // mov rax, [rcx + 0x58]
    0x4c, 0x8b, 0x20, // mov r12, [rax]
    0x4c, 0x89, 0x64, 0x24, 0x20, 0x48, 0xc7, 0x44, 0x24, 0x28, 0x01, 0x00, 0x00, 0x00, 0x0f, 0x28,
    0x44, 0x24, 0x20, 0x66, 0x0f, 0x7f, 0x44, 0x24, 0x20, 0x48, 0x8b, 0x68,
    0x08, // mov rbp, [rax + 8]
    0x48, 0xc1, 0xe5, 0x05, // shl rbp, 5
    0x49, 0x03, 0xec, // add rbp, r12
];

/// The displaced prologue of each hooked entry.
pub(crate) const READER_BEFORE: &[u8] = &[0x48, 0x89, 0x5c, 0x24, 0x18];
pub(crate) const FACET_BEFORE: &[u8] = &[0x48, 0x89, 0x5c, 0x24, 0x08];
pub(crate) const SPARES_BEFORE: &[u8] = &[0x48, 0x89, 0x5c, 0x24, 0x18];

/// The spares query's `movss xmm2, [rip+radius]` that loads its constant
/// 20.0 radius.
const SPARES_LOAD: usize = 0xa7;
const SPARES_LOAD_OPCODE: [u8; 4] = [0xf3, 0x0f, 0x10, 0x15];
/// What replaces it: `movss xmm2, [rdi+0x5c]` (`rdi` holds the facet, and
/// +0x5c is padding in its 0x60 bytes) and a 3-byte nop.
pub(crate) const SPARES_LOAD_AFTER: [u8; 8] = [0xf3, 0x0f, 0x10, 0x57, 0x5c, 0x0f, 0x1f, 0x00];
pub(crate) const SPARES_STOCK: f32 = 20.0;

/// The ammo constructor's `movss xmm0, [rip+radius]`, which loads the global
/// supply radius that ammo and fuel facets start from.
const AMMO_CTOR_LOAD: usize = 0x7e;
const AMMO_CTOR_OPCODE: [u8; 4] = [0xf3, 0x0f, 0x10, 0x05];

/// Every rva the plugin hooks, patches, calls or reads.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Sites {
    pub(crate) reader: usize,
    pub(crate) lookup: usize,
    pub(crate) ammo_query: usize,
    pub(crate) ammo_visual: usize,
    pub(crate) fuel_refresh: usize,
    pub(crate) fuel_visual: usize,
    pub(crate) spares_query: usize,
    /// The spares query's radius load, which the plugin rewrites.
    pub(crate) spares_load: usize,
    /// The global ammo and fuel radius (an `f32`).
    pub(crate) radius: usize,
}

/// The sites in this image, or why this build is not supported.
/// `lookup` is the rva Core resolved for [`LOOKUP`].
pub(crate) fn find(image: &Image, lookup: usize) -> Result<Sites, String> {
    let reader = image.find(&READER)?;
    image.expect("the species row reader", reader, READER_BEFORE)?;
    image.expect(
        "the cell lookup's header read",
        lookup + LOOKUP_HEADER,
        LOOKUP_HEADER_BYTES,
    )?;
    let mut facets = [0; 4];
    for (rva, signature) in
        facets
            .iter_mut()
            .zip([&AMMO_QUERY, &AMMO_VISUAL, &FUEL_REFRESH, &FUEL_VISUAL])
    {
        *rva = image.find(signature)?;
        image.expect(signature.name, *rva, FACET_BEFORE)?;
    }
    let spares_query = image.find(&SPARES_QUERY)?;
    image.expect("the spares supply query", spares_query, SPARES_BEFORE)?;
    let spares_load = spares_query + SPARES_LOAD;
    let constant = rip_load(image, spares_load, &SPARES_LOAD_OPCODE)
        .ok_or_else(|| format!("the spares query has no radius load at {spares_load:#x}"))?;
    match image.u32(constant).map(f32::from_bits) {
        Some(SPARES_STOCK) => {}
        other => {
            return Err(format!(
                "the spares radius at {constant:#x} is {other:?}, not {SPARES_STOCK}"
            ))
        }
    }
    let ctor = image.find(&AMMO_CTOR)?;
    let radius = rip_load(image, ctor + AMMO_CTOR_LOAD, &AMMO_CTOR_OPCODE)
        .ok_or_else(|| format!("the ammo constructor at {ctor:#x} loads no radius"))?;
    let [ammo_query, ammo_visual, fuel_refresh, fuel_visual] = facets;
    Ok(Sites {
        reader,
        lookup,
        ammo_query,
        ammo_visual,
        fuel_refresh,
        fuel_visual,
        spares_query,
        spares_load,
        radius,
    })
}

/// The address an 8-byte `opcode disp32` load at `rva` reads.
fn rip_load(image: &Image, rva: usize, opcode: &[u8; 4]) -> Option<usize> {
    image
        .starts_with(rva, opcode)
        .then(|| image.rip_target(rva + 4, rva + 8))
        .flatten()
}

const READER: Signature = sig(
    "the species row reader",
    &[(
        "48895c24185556574154415541564157488dac24e0feffff4881ec200200000f29b424100200004c8bf9488bb9c80000004533f64885ff7445488d8d60010000e8????????488b18488b07488d9568010000488bcfff5008488b008b4b50394850721b483bc3740c488b4828488bc14885c975ef4885c07405483bc37403498bfe4d8b4f184d8d4720498b17488d4d40e8????????4889bd08010000488d4d40e8????????90488d8dc0000000e8????????488d4d68e8????????4c897424204c8974243048c74424380f000000c64424200041b80d000000488d15????????488d4c2420e8????????904c8d05????????488d542420498d4f20e8????????4c8d856001000033d2488bc8e8????????498b8fc80000008981b8060000488b5424384883fa10723548ffc2488b4c2420488bc14881fa00100000721c4883c227488b49f8482bc14883c0f84883f81f7607ff15????????cce8????????498bbfc80000004881c7c00600004c897424204c8974243048c74424380f000000c64424200041b804000000488d15????????488d4c2420e8????????904c8bc7488d542420498d4f20e8????????483bf8741a4c8b401048837818107203488b00488bd0488bcfe8????????90488b5424384883fa10723548ffc2488b4c2420488bc14881fa00100000721c4883c227488b49f8482bc14883c0f84883f81f7607",
        0,
    )],
);

const AMMO_QUERY: Signature = sig(
    "the ammo supply query",
    &[(
        "48895c240848896c24104889742418574883ec700f29742460488bd9488d7930488bcfe8????????0f57c0f30f7f44244048c744245000000000488b73104885f67409488b76104885f6750233f6f30f10735c488b4b484885c97409488b49104885c9750233c9488b01ff5058488be8488b4b28488b11ff5240488bc8e8????????4885c07430488d0d????????48894c24304889742438488b4830488b01488d54244048895424204c8d4c24300f28d6488bd5ff5010488b5c2440483b5c24487473488b4b18488b01ff90b00000004883782800744f488b4b18488b01ff90b0000000488b48384885c9740d488b01ff90a800000084c0742c488b4708483b47107413488b5318488bc8e8????????4883470808eb0f4c8d4318488bd0488bcfe8????????4883c320483b5c24487592488b5c24404885db743c488b542450482bd34883e2e0488bc34881fa00100000721c4883c227488b5bf8482bc34883c0f84883f81f7607ff15????????cc488bcbe8????????4c8d5c2470498b5b10498b6b18498b73200f28742460498be35fc3",
        0,
    )],
);

const AMMO_VISUAL: Signature = sig(
    "the ammo supply visual",
    &[(
        "48895c2408488974241048897c241841564883ec304883795000488bf9742c488b4928488b01ff5068488bc8488b10ff5238488b5750488bc84c8b0041ff90????????48c7475000000000488b4f28488b01ff5068488bc8488b10ff52384c8bf0488b08488b99????????e8????????488b5728498bce4c8d8020010000ffd38b4f5c4889475089483c488b5f104885db7469488b5b104885db7460488b03ba10000000488bcbff909800000084c07421488bd3488d4c2420e8????????f30f10442420f30f104c2428f30f10542424eb42488b03488bcbff90b0000000488b084885c97416488b01ff5058f30f105004f30f104808f30f1000eb18f30f1015????????f30f100d????????f30f1005????????488b4750498bcef30f114030f30f115034f30f114838498b064c8b4750488b5728488b5c2440488b742448488b7c24504883c430415e48ffa0????????",
        0,
    )],
);

const FUEL_REFRESH: Signature = sig(
    "the fuel supply refresh",
    &[(
        "48895c240848896c241048897424185741544155415641574883ec700f29742460488bd94c8d7128498b0e498b5608483bca740ce8????????498b06498946080f57c0f30f7f44244848c744245800000000488b7b104885ff7409488b7f104885ff750233fff30f107378488b4b504885c97409488b49104885c9750233c9488b01ff5058488bf0488b4b40488b11ff5240488bc8e8????????4885c07430488d0d????????48894c243048897c2438488b4830488b01488d54244848895424204c8d4c24300f28d6488bd6ff5010488b4b104885c9740d488b49104885c9740433ffeb0433ff8bcf488b01ff5078488bc8e8????????4c8be8488b4b104885c97409488b49104885c97503488bcf488b01ff90b00000004c8b60204d85e40f84????????4d85ed0f84????????488b6c2450488b4c2448483bcd0f84????????488d71186666660f1f840000000000488b0e488b01ff90b00000004c8b78204d85ff7438498b4500488bb8b0000000498b0424498bccff50508bd8498b17498bcfff5250448bc38bd0498bcdffd783c0fea9fdffffff0f84????????488b0ee8????????84c00f84????????488b1e33ff48897c243848897c2440488bd3488d4c2440e8????????488b03488bcbff90b0000000488b10488d4c2438e8????????488b03488bcbff90b0000000488b48384885c9740b488b01ff90a0000000",
        0,
    )],
);

const FUEL_VISUAL: Signature = sig(
    "the fuel supply visual",
    &[(
        "48895c2408488974241048897c241841564883ec304883797000488bf9742c488b4940488b01ff5068488bc8488b10ff5238488b5770488bc84c8b0041ff90????????48c7477000000000488b4f40488b01ff5068488bc8488b10ff52384c8bf0488b08488b99????????e8????????488b5740498bce4c8d8000010000ffd38b4f784889477089483c488b5f104885db7469488b5b104885db7460488b03ba10000000488bcbff909800000084c07421488bd3488d4c2420e8????????f30f10442420f30f104c2428f30f10542424eb42488b03488bcbff90b0000000488b084885c97416488b01ff5058f30f105004f30f104808f30f1000eb18f30f1015????????f30f100d????????f30f1005????????488b4770498bcef30f114030f30f115034f30f114838498b064c8b4770488b5740488b5c2440488b742448488b7c24504883c430415e48ffa0????????",
        0,
    )],
);

const SPARES_QUERY: Signature = sig(
    "the spares supply query",
    &[(
        "48895c241848896c2420565741564883ec60488bf933f689b424800000004c8d7128498bcee8????????0f57c0f30f7f4424404889742450488b5f104885db7409488b5b104885db750233db488b4f404885c97409488b49104885c9750233c9488b01ff5058488be8488b4f20488b11ff5240488bc8e8????????4885c07435488d0d????????48894c243048895c2438488b4830488b01488d54244048895424204c8d4c2430f30f1015????????488bd5ff5010488b6c2440483b6c24480f84????????488bbc24800000000f1f00488b4d18488b01ff90b000000048837828000f84????????488b4d184885c9741683ce01488d942488000000ff15????????488b18eb0783ce0233ff33db48899c24800000004885db74178b4b088d410189430885c9750a488b03488bcbff50089040f6c602741883e6fd4885ff7410834708ff750a488b07488bcfff50109040f6c601741d83e6fe488b8c24880000004885c9740d834108ff7507488b01ff501090498b5608493b5610742648891a4885db74178b4b088d410189430885c9750a488b03488bcbff5008904983460808eb184c8d842480000000498bcee8????????488b9c24800000004885db7410834308ff750a488b03488bcbff5010904883c520483b6c24480f85????????488b6c24404885ed743c488b542450482bd54883e2e0488bc54881fa00100000",
        0,
    )],
);

const AMMO_CTOR: Signature = sig(
    "the ammo supply constructor",
    &[(
        "48894c24085355565741544155415641574883ec384c8bfa4c8be14533ed418bf54489ac2488000000e8????????90488d05????????49890424488d05????????4989442420498b07488d15????????498bcfff502849894424284d896c24304d896c24384d896c24404d896c24484d896c24504d896c24704d896c2478f30f1005????????f3410f1144245c498b07488d942488000000498bcfff5020488bd0488d8c2498000000e8????????488b8c24980000004885c97409488b59104885db7503498bdd4885c9740d834108ff7507488b01ff501090488bd3498d4c2448e8????????498b07498bcfff5008488bd8498d54245841b801000000488b08ff15????????498d54245941b801000000488b0bff15????????498d54246041b804000000488b0bff15????????498d54246441b804000000488b0bff15????????498d54246841b804000000488b0bff15????????498b07498bcfff50108338097708752f8378044c722941b801000000488d942488000000488b0bff15????????80bc2488000000007408498bcce8????????4c89ac2490000000498b07498bcfff500841b808000000488d942490000000488b08ff15????????498bed4c39ac24900000000f84????????488bbc248000000066660f1f840000000000498b07488d942498000000498bcfff5020488bd0488d4c2420e8????????",
        0,
    )],
);

#[cfg(test)]
mod tests {
    use super::*;
    use defiance_core::sites::{reference, BUILDS_2026};

    /// Each build's sites, in [`BUILDS_2026`] order, as mapped by hand from
    /// Steam 2026-09-25 (the 2026-12-10 rows are the resolver's, diffed
    /// against the 2026-10-07 functions): reader, lookup, ammo query, ammo
    /// visual, fuel refresh, fuel visual, spares query, global radius.
    const EXPECTED: [[usize; 8]; 8] = [
        [
            0x3b6540, 0x3bbad0, 0x120470, 0x120610, 0x35ece0, 0x35f000, 0x439580, 0x874f3c,
        ],
        [
            0x3b65d0, 0x3bbb60, 0x120500, 0x1206a0, 0x35ed70, 0x35f090, 0x439610, 0x874f9c,
        ],
        [
            0x3b6710, 0x3bbca0, 0x120470, 0x120610, 0x35ece0, 0x35f000, 0x439bc0, 0x875f4c,
        ],
        [
            0x3b67a0, 0x3bbd30, 0x120500, 0x1206a0, 0x35ed70, 0x35f090, 0x439c50, 0x875f8c,
        ],
        [
            0x3ba140, 0x3bf6d0, 0x120470, 0x120610, 0x362710, 0x362a30, 0x43d610, 0x87bf2c,
        ],
        [
            0x3ba1d0, 0x3bf760, 0x120500, 0x1206a0, 0x3627a0, 0x362ac0, 0x43d6a0, 0x87bf9c,
        ],
        [
            0x3ba250, 0x3bf7e0, 0x120450, 0x1205f0, 0x362820, 0x362b40, 0x43d720, 0x87bf3c,
        ],
        [
            0x3ba2e0, 0x3bf870, 0x1204e0, 0x120680, 0x3628b0, 0x362bd0, 0x43d7b0, 0x87bfdc,
        ],
    ];

    #[test]
    fn the_sites_resolve_in_every_2026_build() {
        assert_eq!(EXPECTED.len(), BUILDS_2026.len());
        for (build, expected) in BUILDS_2026.iter().zip(EXPECTED) {
            let Some(mapped) = reference(build, "logic.dll") else {
                eprintln!("skipping {build}: no bin/{build}/logic.dll");
                continue;
            };
            let [reader, lookup, ammo_query, ammo_visual, fuel_refresh, fuel_visual, spares_query, radius] =
                expected;
            let expected = Sites {
                reader,
                lookup,
                ammo_query,
                ammo_visual,
                fuel_refresh,
                fuel_visual,
                spares_query,
                spares_load: spares_query + SPARES_LOAD,
                radius,
            };
            assert_eq!(
                find(&Image::mapped(&mapped), lookup),
                Ok(expected),
                "{build}"
            );
        }
    }

    #[test]
    fn a_changed_spares_load_is_refused() {
        let Some(mapped) = reference(BUILDS_2026[0], "logic.dll") else {
            return;
        };
        let mut changed = mapped.image.clone();
        // The spares radius load writes xmm3 instead of xmm2.
        changed[EXPECTED[0][6] + SPARES_LOAD + 3] = 0x1d;
        let image = Image {
            image: &changed,
            base: mapped.base,
        };
        assert!(find(&image, EXPECTED[0][1]).is_err());
    }

    #[test]
    fn a_moved_view_header_is_refused() {
        let Some(mapped) = reference(BUILDS_2026[0], "logic.dll") else {
            return;
        };
        let mut changed = mapped.image.clone();
        // The lookup reads the header from [view + 0x60].
        changed[EXPECTED[0][1] + LOOKUP_HEADER + 3] = 0x60;
        let image = Image {
            image: &changed,
            base: mapped.base,
        };
        assert!(find(&image, EXPECTED[0][1]).is_err());
    }
}
