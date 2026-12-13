//! Where Galileo's two table-provider dispatchers live in a galileo.dll.
//!
//! Each dispatcher is `bool(provider*, const std::string* name, table* out)`:
//! it tries the XML, text and `.lbox` loaders in turn on `name` (which has no
//! extension) and returns true on the first that fills `out`. Each is slot 1
//! of its provider's vtable; slot 0 is the destructor both providers share.
//! The ANSI table cache's provider comes first in the image, the UTF-8 one
//! second.
//!
//! The compiler may inline the three loaders into a dispatcher, so only a
//! dispatcher that calls them has a stable body ([`DISPATCHER`]). At least
//! one must match it; the vtables then name the pair: the vtables whose
//! slot 0 is that dispatcher's destructor must hold exactly two different
//! slot 1 functions, every match among them.
use defiance_sites::{code_ranges, Image};

/// The entry instructions a dispatcher that calls its loaders starts with:
/// `mov [rsp+8],rbx; push rdi; sub rsp,0x20; mov rbx,r8; mov rdi,rdx`.
const ENTRY_CALLS: &[u8] = &[
    0x48, 0x89, 0x5c, 0x24, 0x08, 0x57, 0x48, 0x83, 0xec, 0x20, 0x49, 0x8b, 0xd8, 0x48, 0x8b, 0xfa,
];

/// The entry instructions a dispatcher with its loaders inlined starts with:
/// `mov [rsp+8],rbx; mov [rsp+0x18],rsi; push rbp; push rdi; push r12;
/// push r14`.
const ENTRY_INLINED: &[u8] = &[
    0x48, 0x89, 0x5c, 0x24, 0x08, 0x48, 0x89, 0x74, 0x24, 0x18, 0x55, 0x57, 0x41, 0x54, 0x41, 0x56,
];

/// The entries a hook relocates, whole and position-independent; a
/// dispatcher that starts with neither is refused.
const ENTRIES: [&[u8]; 2] = [ENTRY_CALLS, ENTRY_INLINED];

const DISPATCHER: &str = "48 89 5c 24 08 57 48 83 ec 20 49 8b d8 48 8b fa \
    e8 ?? ?? ?? ?? 84 c0 75 29 4c 8b c3 48 8b d7 \
    e8 ?? ?? ?? ?? 84 c0 75 1a 4c 8b c3 48 8b d7 \
    e8 ?? ?? ?? ?? 84 c0 75 0b";

/// A dispatcher's rva and the entry bytes its hook relocates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Dispatcher {
    pub rva: usize,
    pub entry: &'static [u8],
}

/// The ANSI and UTF-8 provider dispatchers, or why this build is not
/// supported.
pub(crate) fn dispatchers(image: &Image) -> Result<[Dispatcher; 2], String> {
    let pattern = defiance_sites::pattern::parse(DISPATCHER)?;
    let code = code_ranges(image.image);
    let is_code = |rva: usize| {
        code.iter()
            .any(|(start, end)| (*start..*end).contains(&rva))
    };
    let mut matches = Vec::new();
    for (start, end) in &code {
        let Some(bytes) = image.image.get(*start..(*end).min(image.image.len())) else {
            continue;
        };
        matches.extend(
            defiance_sites::scan::scan(bytes, &pattern)
                .into_iter()
                .map(|at| start + at),
        );
    }
    if matches.is_empty() {
        return Err("no table provider dispatcher calls its loaders".into());
    }
    // Every (slot 0, slot 1) pair of code pointers outside the code: the
    // vtables' first two slots among them.
    let mut pairs = Vec::new();
    let mut previous = None;
    for rva in (0..image.image.len().saturating_sub(7)).step_by(8) {
        let target = image
            .u64(rva)
            .and_then(|va| (va as usize).checked_sub(image.base))
            .filter(|&target| !is_code(rva) && is_code(target));
        if let (Some(first), Some(second)) = (previous, target) {
            pairs.push((first, second));
        }
        previous = target;
    }
    let mut destructors: Vec<usize> = pairs
        .iter()
        .filter(|(_, method)| matches.contains(method))
        .map(|(destructor, _)| *destructor)
        .collect();
    destructors.sort_unstable();
    destructors.dedup();
    let [destructor] = destructors[..] else {
        return Err(format!(
            "the table provider dispatchers follow {} different destructors in vtables, not 1",
            destructors.len()
        ));
    };
    let mut found: Vec<usize> = pairs
        .iter()
        .filter(|(first, _)| *first == destructor)
        .map(|(_, method)| *method)
        .collect();
    found.sort_unstable();
    found.dedup();
    if let Some(stray) = matches.iter().find(|rva| !found.contains(rva)) {
        return Err(format!(
            "the table provider dispatcher at {stray:#x} is not in the providers' vtables"
        ));
    }
    let [ansi, utf8] = found[..] else {
        return Err(format!(
            "the table provider vtables hold {} dispatchers, not 2",
            found.len()
        ));
    };
    let dispatcher = |rva: usize| {
        ENTRIES
            .into_iter()
            .find(|entry| image.starts_with(rva, entry))
            .map(|entry| Dispatcher { rva, entry })
            .ok_or_else(|| format!("the table provider dispatcher at {rva:#x} starts differently"))
    };
    Ok([dispatcher(ansi)?, dispatcher(utf8)?])
}

#[cfg(test)]
mod tests {
    use super::*;
    use defiance_core::sites::{reference, BUILDS};

    /// The builds that ship galileo.dll in `bin/`, with their dispatchers.
    const EXPECTED: [(&str, [usize; 2]); 5] = [
        ("gog/2026-09-25", [0x28fa0, 0x2a6b0]),
        ("gog/2026-10-07", [0x29090, 0x2a7e0]),
        ("steam/2026-10-07", [0x29090, 0x2a7e0]),
        ("gog/2026-12-10", [0x2def0, 0x2f820]),
        ("steam/2026-12-10", [0x2def0, 0x2f820]),
    ];

    #[test]
    fn both_dispatchers_resolve_in_every_build() {
        for build in BUILDS {
            let Some(mapped) = reference(build, "galileo.dll") else {
                eprintln!("skipping {build}: no bin/{build}/galileo.dll");
                continue;
            };
            let found = dispatchers(&Image::mapped(&mapped)).map(|found| found.map(|d| d.rva));
            match EXPECTED.iter().find(|(name, _)| *name == build) {
                Some((_, expected)) => assert_eq!(found, Ok(*expected), "{build}"),
                None => assert!(found.is_ok(), "{build}: {found:?}"),
            }
        }
    }

    #[test]
    fn an_inlined_dispatcher_is_found_through_the_vtables() {
        let Some(mapped) = reference("gog/2026-12-10", "galileo.dll") else {
            return;
        };
        let [ansi, utf8] = dispatchers(&Image::mapped(&mapped)).unwrap();
        assert_eq!(ansi.entry, ENTRY_INLINED);
        assert_eq!(utf8.entry, ENTRY_CALLS);
    }

    #[test]
    fn a_changed_or_missing_dispatcher_is_refused() {
        for (build, [ansi, utf8]) in [EXPECTED[0], EXPECTED[3]] {
            let Some(mapped) = reference(build, "galileo.dll") else {
                continue;
            };
            let refused = |at: &[usize]| {
                let mut changed = mapped.image.clone();
                for &at in at {
                    changed[at] ^= 1;
                }
                let image = Image {
                    image: &changed,
                    base: mapped.base,
                };
                dispatchers(&image).is_err()
            };
            // No dispatcher calls its loaders.
            assert!(refused(&[ansi + 0x18, utf8 + 0x18]), "{build}");
            // A dispatcher's entry is not one the hook relocates.
            assert!(refused(&[ansi + 1]), "{build}");
            assert!(refused(&[utf8 + 1]), "{build}");
        }
    }
}
