//! Where Galileo's two table-provider dispatchers live in a galileo.dll.
//!
//! Each dispatcher is `bool(provider*, const std::string* name, table* out)`:
//! it tries the XML, text and `.lbox` loaders in turn on `name` (which has no
//! extension) and returns true on the first that fills `out`. The ANSI
//! table cache's provider (vtable slot 1) comes first in the image, the UTF-8
//! one second; their bodies are byte-identical, so one pattern finds both and
//! must find exactly two.
use defiance_sites::{code_ranges, Image};

/// The entry instructions the hooks relocate: `mov [rsp+8],rbx; push rdi;
/// sub rsp,0x20; mov rbx,r8; mov rdi,rdx`, all position-independent.
pub(crate) const ENTRY_BEFORE: &[u8] = &[
    0x48, 0x89, 0x5c, 0x24, 0x08, 0x57, 0x48, 0x83, 0xec, 0x20, 0x49, 0x8b, 0xd8, 0x48, 0x8b, 0xfa,
];

const DISPATCHER: &str = "48 89 5c 24 08 57 48 83 ec 20 49 8b d8 48 8b fa \
    e8 ?? ?? ?? ?? 84 c0 75 29 4c 8b c3 48 8b d7 \
    e8 ?? ?? ?? ?? 84 c0 75 1a 4c 8b c3 48 8b d7 \
    e8 ?? ?? ?? ?? 84 c0 75 0b";

/// The rvas of the ANSI and UTF-8 provider dispatchers, or why this build is
/// not supported.
pub(crate) fn dispatchers(image: &Image) -> Result<[usize; 2], String> {
    let pattern = defiance_sites::pattern::parse(DISPATCHER)?;
    let mut found = Vec::new();
    for (start, end) in code_ranges(image.image) {
        let Some(code) = image.image.get(start..end.min(image.image.len())) else {
            continue;
        };
        found.extend(
            defiance_sites::scan::scan(code, &pattern)
                .into_iter()
                .map(|at| start + at),
        );
    }
    match found[..] {
        [ansi, utf8] => Ok([ansi, utf8]),
        _ => Err(format!(
            "the table provider dispatcher matches {} places, not 2",
            found.len()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use defiance_core::sites::{reference, BUILDS};

    /// The builds that ship galileo.dll in `bin/`, with their dispatchers.
    const EXPECTED: [(&str, [usize; 2]); 3] = [
        ("gog/2026-09-25", [0x28fa0, 0x2a6b0]),
        ("gog/2026-10-07", [0x29090, 0x2a7e0]),
        ("steam/2026-10-07", [0x29090, 0x2a7e0]),
    ];

    #[test]
    fn both_dispatchers_resolve_in_every_build() {
        for build in BUILDS {
            let Some(mapped) = reference(build, "galileo.dll") else {
                eprintln!("skipping {build}: no bin/{build}/galileo.dll");
                continue;
            };
            let found = dispatchers(&Image::mapped(&mapped));
            match EXPECTED.iter().find(|(name, _)| *name == build) {
                Some((_, expected)) => assert_eq!(found, Ok(*expected), "{build}"),
                None => assert!(found.is_ok(), "{build}: {found:?}"),
            }
            for rva in found.unwrap() {
                assert!(
                    Image::mapped(&mapped).starts_with(rva, ENTRY_BEFORE),
                    "{build}"
                );
            }
        }
    }

    #[test]
    fn a_third_or_missing_dispatcher_is_refused() {
        let Some(mapped) = reference(EXPECTED[0].0, "galileo.dll") else {
            return;
        };
        let [ansi, _] = EXPECTED[0].1;
        let mut changed = mapped.image.clone();
        changed[ansi + 0x18] ^= 1;
        let image = Image {
            image: &changed,
            base: mapped.base,
        };
        assert!(dispatchers(&image).is_err());
    }
}
