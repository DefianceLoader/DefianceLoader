//! Finding a plugin's native sites by signature and RTTI instead of by build.
//!
//! A plugin names each function, call site or vtable it needs by what the code
//! looks like, not by where one build put it: a byte signature (hex with `??`
//! wildcards, rel32 targets and RIP displacements wildcarded, struct offsets
//! kept) or an MSVC RTTI class name. Each must resolve to exactly one place,
//! so a build where a site moved or changed shape resolves to an error and the
//! plugin writes nothing.
//!
//! The same [`Image`] reads a running module ([`Image::loaded`]) and a DLL
//! mapped from disk ([`Image::mapped`] over [`pe::map`]), so a plugin's site
//! resolution can be tested offline against every game build it supports.
//!
//! ```
//! use defiance_sites::{sig, Image, Signature};
//!
//! // One site, with one signature per shape the code takes across builds.
//! const UPDATE: Signature = sig(
//!     "Unit::update",
//!     &[("48895c2408 57 4883ec20 488bd9", 0), ("4053 4883ec20 488bd9", 0)],
//! );
//!
//! let mut bytes = vec![0xccu8; 64];
//! bytes[16..25].copy_from_slice(&[0x40, 0x53, 0x48, 0x83, 0xec, 0x20, 0x48, 0x8b, 0xd9]);
//! let image = Image { image: &bytes, base: 0x1_8000_0000 };
//! assert_eq!(image.find(&UPDATE), Ok(16));
//! ```
//!
//! The crate holds no knowledge of any game build: the signatures and class
//! names are the plugin's.

#![deny(missing_docs)]

pub mod decode;
pub mod exports;
pub mod pattern;
pub mod pe;
pub mod rtti;
pub mod scan;
pub mod unwind;

pub use unwind::Function;

/// One site's signatures and how far into each match the site lies. Builds
/// whose code differs at the site get one alternative each; together they must
/// find exactly one place.
pub struct Signature {
    /// The site's name, used in every error about it.
    pub name: &'static str,
    /// (signature text, offset of the site from the start of a match). The
    /// text is what [`pattern::parse`] reads.
    pub alternatives: &'static [(&'static str, usize)],
}

/// A site found by `alternatives`: (signature, offset of the site in it).
pub const fn sig(name: &'static str, alternatives: &'static [(&'static str, usize)]) -> Signature {
    Signature { name, alternatives }
}

/// Why [`Image::find_any`] found no single place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FindError {
    /// The alternative at this index is not valid signature text.
    Pattern(usize, String),
    /// No alternative matches.
    NotFound,
    /// The alternatives match this many different places.
    Ambiguous(usize),
}

/// A module image laid out as mapped: `image[rva]` is the byte at `base + rva`.
/// `base` is where the image's absolute addresses point (the load address for a
/// running module, the preferred base for a file mapped from disk).
pub struct Image<'a> {
    /// The image bytes, indexed by rva.
    pub image: &'a [u8],
    /// The address that rva 0 stands for.
    pub base: usize,
}

impl<'a> Image<'a> {
    /// A loaded module's image, readable in place.
    ///
    /// # Safety
    /// `base..base + size` must be a mapped module that stays loaded for `'a`.
    pub unsafe fn loaded(base: *const u8, size: usize) -> Self {
        Image {
            image: unsafe { core::slice::from_raw_parts(base, size) },
            base: base as usize,
        }
    }

    /// A DLL mapped from disk.
    pub fn mapped(mapped: &'a pe::Mapped) -> Self {
        Image {
            image: &mapped.image,
            base: mapped.base,
        }
    }

    /// The rva of the one place `signature` finds. Matches of different
    /// alternatives at the same site count once; none, or more than one, is an
    /// error naming the site.
    pub fn find(&self, signature: &Signature) -> Result<usize, String> {
        match self.find_any(signature.alternatives) {
            Ok((rva, _)) => Ok(rva),
            Err(FindError::Pattern(_, e)) => Err(format!("{}: {e}", signature.name)),
            Err(FindError::NotFound) => Err(format!("{} not found", signature.name)),
            Err(FindError::Ambiguous(n)) => Err(format!("{} matches {n} places", signature.name)),
        }
    }

    /// [`Image::find`] over alternatives that need not be static: the rva of
    /// the one place they find, and the index of the first alternative that
    /// finds it.
    pub fn find_any<S: AsRef<str>>(
        &self,
        alternatives: &[(S, usize)],
    ) -> Result<(usize, usize), FindError> {
        let mut found = Vec::new();
        for (index, (text, at)) in alternatives.iter().enumerate() {
            let pattern =
                pattern::parse(text.as_ref()).map_err(|e| FindError::Pattern(index, e))?;
            found.extend(
                scan::scan(self.image, &pattern)
                    .into_iter()
                    .filter_map(|hit| Some((hit.checked_add(*at)?, index))),
            );
        }
        found.sort_unstable();
        found.dedup_by_key(|(rva, _)| *rva);
        match found.as_slice() {
            [hit] => Ok(*hit),
            [] => Err(FindError::NotFound),
            hits => Err(FindError::Ambiguous(hits.len())),
        }
    }

    /// The rva of a direct `call rel32` found by `signature`.
    pub fn call(&self, signature: &Signature) -> Result<usize, String> {
        let rva = self.find(signature)?;
        if self.image.get(rva) != Some(&0xe8) {
            return Err(format!("{} is not a direct call", signature.name));
        }
        Ok(rva)
    }

    /// The target rva of the `call rel32` or `jmp rel32` at `rva`.
    pub fn branch_target(&self, rva: usize) -> Option<usize> {
        if !matches!(self.image.get(rva), Some(0xe8 | 0xe9)) {
            return None;
        }
        let rel = i32::from_le_bytes(self.image.get(rva + 1..rva + 5)?.try_into().ok()?);
        rva.checked_add(5)?.checked_add_signed(rel as isize)
    }

    /// The rva a RIP-relative operand points at: `field` is the rva of its
    /// four-byte displacement and `next` the rva of the next instruction.
    pub fn rip_target(&self, field: usize, next: usize) -> Option<usize> {
        let rel = i32::from_le_bytes(self.image.get(field..field + 4)?.try_into().ok()?);
        next.checked_add_signed(rel as isize)
    }

    /// Whether the code at `rva` starts with `bytes`.
    pub fn starts_with(&self, rva: usize, bytes: &[u8]) -> bool {
        rva.checked_add(bytes.len())
            .and_then(|end| self.image.get(rva..end))
            == Some(bytes)
    }

    /// Ok if the code at `rva` starts with `bytes`: an entry hook relocates
    /// exactly these instructions, so a build whose prologue differs is refused
    /// rather than half-copied.
    pub fn expect(&self, what: &str, rva: usize, bytes: &[u8]) -> Result<(), String> {
        if self.starts_with(rva, bytes) {
            Ok(())
        } else {
            Err(format!("{what} at {rva:#x} starts differently"))
        }
    }

    /// The vtables of exactly `class` ([`rtti::find`] matches substrings).
    /// `class` is the mangled name, `.?AVWidget@@`. A template's name may also
    /// be given cut after its first `@@` (`.?AV?$Box@VWidget@@` for
    /// `.?AV?$Box@VWidget@@@@`, see [`rtti::cut_name`]); that short form also
    /// matches any other instance of the template with the same first argument.
    pub fn vtables(&self, class: &str) -> Vec<rtti::Vtable> {
        let code = code_ranges(self.image);
        let is_code = |rva: usize| code.iter().any(|(start, end)| rva >= *start && rva < *end);
        rtti::find(self.image, self.base, class, &is_code)
            .into_iter()
            .filter(|vtable| vtable.mangled == class || rtti::cut_name(&vtable.mangled) == class)
            .collect()
    }

    /// The one vtable of exactly `class`.
    pub fn vtable(&self, class: &str) -> Result<rtti::Vtable, String> {
        let mut found = self.vtables(class);
        match found.len() {
            1 => Ok(found.remove(0)),
            0 => Err(format!("no {class} vtable")),
            n => Err(format!("{n} {class} vtables")),
        }
    }

    /// The vtables of exactly `class` that their complete object locators
    /// place at offset zero; [`Image::primary_vtable`] requires one.
    pub fn primary_vtables(&self, class: &str) -> Vec<rtti::Vtable> {
        self.vtables(class)
            .into_iter()
            .filter(|vtable| self.u32(vtable.locator + 4) == Some(0))
            .collect()
    }

    /// The one vtable of exactly `class` that its complete object locator
    /// places at offset zero (the primary one, not a secondary base's).
    pub fn primary_vtable(&self, class: &str) -> Result<rtti::Vtable, String> {
        let mut found = self.primary_vtables(class);
        match found.len() {
            1 => Ok(found.remove(0)),
            0 => Err(format!("no primary {class} vtable")),
            n => Err(format!("{n} primary {class} vtables")),
        }
    }

    /// The rvas of the type descriptors of exactly `class` (mangled,
    /// `.?AVWidget@@`); see [`rtti::type_descriptors`].
    pub fn type_descriptors(&self, class: &str) -> Vec<usize> {
        rtti::type_descriptors(self.image, class)
    }

    /// The method rva in `slot` of the primary vtable of `class`.
    pub fn method(&self, class: &str, slot: usize) -> Result<usize, String> {
        let vtable = self.primary_vtable(class)?;
        vtable
            .methods
            .get(slot)
            .copied()
            .ok_or_else(|| format!("{class} has no method {slot}"))
    }

    /// The byte range of the optional header's data directory `index`, or
    /// `None` when the image has no PE32+ header, the directory is empty, or
    /// it runs past the image's end.
    pub(crate) fn data_directory(&self, index: usize) -> Option<core::ops::Range<usize>> {
        let pe = self.u32(0x3c)? as usize;
        if self.image.get(pe..pe.checked_add(4)?)? != b"PE\0\0" {
            return None;
        }
        let optional = pe + 24;
        let magic = self.image.get(optional..optional + 2)?;
        if u16::from_le_bytes([magic[0], magic[1]]) != PE32_PLUS {
            return None;
        }
        let directory = optional + DATA_DIRECTORIES + index * 8;
        let start = self.u32(directory)? as usize;
        let end = start.checked_add(self.u32(directory + 4)? as usize)?;
        (start != 0 && end <= self.image.len()).then_some(start..end)
    }

    /// The little-endian `u32` at `rva`, or `None` past the image's end.
    pub fn u32(&self, rva: usize) -> Option<u32> {
        Some(u32::from_le_bytes(
            self.image.get(rva..rva.checked_add(4)?)?.try_into().ok()?,
        ))
    }

    /// The little-endian `u64` at `rva`, or `None` past the image's end.
    pub fn u64(&self, rva: usize) -> Option<u64> {
        Some(u64::from_le_bytes(
            self.image.get(rva..rva.checked_add(8)?)?.try_into().ok()?,
        ))
    }
}

const IMAGE_SCN_MEM_EXECUTE: u32 = 0x2000_0000;
/// The offset of the data directories in a PE32+ optional header.
const DATA_DIRECTORIES: usize = 112;
/// The PE32+ optional header magic.
const PE32_PLUS: u16 = 0x20b;

/// The (start, end) rvas of the executable sections, read from the image's own
/// section table, which a mapped module keeps at its start. Empty when the
/// image has no valid PE header.
pub fn code_ranges(image: &[u8]) -> Vec<(usize, usize)> {
    let u16_at = |o: usize| {
        image
            .get(o..o + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
    };
    let u32_at = |o: usize| {
        image
            .get(o..o + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let mut out = Vec::new();
    let Some(pe) = u32_at(0x3c).map(|v| v as usize) else {
        return out;
    };
    if image.get(pe..pe + 4) != Some(b"PE\0\0") {
        return out;
    }
    let (Some(sections), Some(optional_size)) = (u16_at(pe + 6), u16_at(pe + 20)) else {
        return out;
    };
    let table = pe + 24 + optional_size as usize;
    for i in 0..sections as usize {
        let s = table + i * 40;
        let (Some(size), Some(va), Some(characteristics)) =
            (u32_at(s + 8), u32_at(s + 12), u32_at(s + 36))
        else {
            break;
        };
        if characteristics & IMAGE_SCN_MEM_EXECUTE != 0 {
            out.push((va as usize, (va + size) as usize));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alternatives_must_find_one_place_together() {
        let mut image = vec![0u8; 64];
        image[10..14].copy_from_slice(&[1, 2, 3, 4]);
        image[30..34].copy_from_slice(&[5, 6, 7, 8]);
        let image = Image {
            image: &image,
            base: 0,
        };
        let one = sig("one", &[("01020304", 1), ("09090909", 0)]);
        assert_eq!(image.find(&one), Ok(11));
        let two = sig("two", &[("01020304", 0), ("05060708", 0)]);
        assert_eq!(image.find(&two), Err("two matches 2 places".into()));
        let same = sig("same", &[("01020304", 2), ("0304", 0)]);
        assert_eq!(image.find(&same), Ok(12));
        let owned = vec![("09090909".to_string(), 0), ("0304".to_string(), 0)];
        assert_eq!(image.find_any(&owned), Ok((12, 1)));
        assert_eq!(
            image.find_any(&[("0102", 0), ("0506", 0)]),
            Err(FindError::Ambiguous(2))
        );
        assert_eq!(image.find_any(&[("0a0b", 0)]), Err(FindError::NotFound));
        assert!(matches!(
            image.find_any(&[("0102", 0), ("zz", 0)]),
            Err(FindError::Pattern(1, _))
        ));
    }

    #[test]
    fn reads_stop_at_the_image_end() {
        let bytes = [1u8, 0, 0, 0, 0xe8, 0xfb, 0xff, 0xff, 0xff];
        let image = Image {
            image: &bytes,
            base: 0,
        };
        assert_eq!(image.u32(0), Some(1));
        assert_eq!(image.u32(6), None);
        assert_eq!(image.u64(usize::MAX), None);
        assert_eq!(image.branch_target(4), Some(4));
        assert!(image.starts_with(4, &[0xe8]));
        assert!(image.expect("x", 4, &[0xe9]).is_err());
    }
}
