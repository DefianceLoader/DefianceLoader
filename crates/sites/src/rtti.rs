//! MSVC RTTI, read from a live module: class name to vtable to methods.
//!
//! This is `tools/rtti.py`'s walk, on a module image in memory rather than a PE
//! on disk. The layout is the same:
//!
//! - a *type descriptor* holds the mangled name at `+16` (`.?AVWidget@@`);
//! - a *complete object locator* stores the descriptor as an image-relative
//!   offset in its fourth field, and is found by searching for that offset;
//! - a *vtable*'s `[-1]` slot holds the locator's absolute address, so its
//!   methods begin eight bytes after that pointer.
//!
//! What RTTI does not carry is a *name* per method: the slots are in
//! declaration order with no labels. `find` gives the addresses; naming them is
//! the loader's `rtti_method`, from a table the analysis tools produce.

/// One class's vtable, with the methods that could be read from it.
pub struct Vtable {
    /// the mangled name, `.?AVWidget@@`
    pub mangled: String,
    /// the descriptor's rva
    pub descriptor: usize,
    /// the complete object locator's rva
    pub locator: usize,
    /// the first method slot, just past the locator pointer
    pub methods_at: usize,
    /// method rvas, in slot order, stopping at the first non-code slot
    pub methods: Vec<usize>,
}

/// The classes whose mangled name contains `class`, each with its vtable and
/// methods. `is_code` says whether a method rva is executable, which is how the
/// walk knows where a vtable ends and the next data begins.
pub fn find(
    image: &[u8],
    base: usize,
    class: &str,
    is_code: &dyn Fn(usize) -> bool,
) -> Vec<Vtable> {
    let mut out = Vec::new();
    for (mangled, descriptor) in descriptors(image) {
        if !mangled.contains(class) {
            continue;
        }
        for locator in locators(image, descriptor) {
            for methods_at in vtables(image, base, locator) {
                let methods = methods(image, base, methods_at, is_code);
                out.push(Vtable {
                    mangled: mangled.clone(),
                    descriptor,
                    locator,
                    methods_at,
                    methods,
                });
            }
        }
    }
    out
}

/// The method address in `slot` (zero-based) of the first vtable of `class`, as
/// an rva, or `None`.
pub fn method(
    image: &[u8],
    base: usize,
    class: &str,
    slot: usize,
    is_code: &dyn Fn(usize) -> bool,
) -> Option<usize> {
    let found = find(image, base, class, is_code);
    found
        .first()
        .and_then(|vtable| vtable.methods.get(slot).copied())
}

/// Every NUL-terminated `.?AV...@@` / `.?AU...@@` string, as (mangled,
/// descriptor rva). The descriptor is sixteen bytes before the name. The name
/// runs to its NUL: a template's name holds `@@` before its end
/// (`.?AV?$Box@VWidget@@@@`).
fn descriptors(image: &[u8]) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while let Some(found) = image[at..].windows(3).position(|w| w == b".?A") {
        let start = at + found;
        let kind = image.get(start + 3);
        if kind == Some(&b'V') || kind == Some(&b'U') {
            if let Some(end) = image[start..].iter().position(|&b| b == 0) {
                let text_end = start + end;
                let text = &image[start..text_end];
                if start >= 16 && text.ends_with(b"@@") {
                    if let Ok(text) = std::str::from_utf8(text) {
                        out.push((text.to_string(), start - 16));
                    }
                }
                at = text_end;
                continue;
            }
        }
        at = start + 1;
    }
    out
}

/// `mangled` up to and including its first `@@`: the whole name for a plain
/// class, the outer template and its first argument for a template.
pub fn cut_name(mangled: &str) -> &str {
    mangled
        .find("@@")
        .map_or(mangled, |end| &mangled[..end + 2])
}

/// The complete object locators whose descriptor field points at `descriptor`.
fn locators(image: &[u8], descriptor: usize) -> Vec<usize> {
    let want = (descriptor as u32).to_le_bytes();
    let mut out = Vec::new();
    let mut at = 0usize;
    while let Some(found) = image[at..].windows(4).position(|w| w == want) {
        let field = at + found;
        if field >= 12 {
            let locator = field - 12;
            // the record's first field is a signature of 0 or 1
            if let Some(signature) = u32_at(image, locator) {
                if signature <= 1 {
                    out.push(locator);
                }
            }
        }
        at = field + 1;
    }
    out
}

/// The vtables whose `[-1]` slot holds this locator's absolute address.
fn vtables(image: &[u8], base: usize, locator: usize) -> Vec<usize> {
    let want = (base.wrapping_add(locator) as u64).to_le_bytes();
    let mut out = Vec::new();
    let mut at = 0usize;
    while let Some(found) = image[at..].windows(8).position(|w| w == want) {
        out.push(at + found + 8);
        at = at + found + 1;
    }
    out
}

/// The method rvas from a vtable, stopping at the first slot that is null,
/// outside the module, or not code.
fn methods(
    image: &[u8],
    base: usize,
    mut at: usize,
    is_code: &dyn Fn(usize) -> bool,
) -> Vec<usize> {
    let mut out = Vec::new();
    while let Some(value) = u64_at(image, at) {
        if value < base as u64 {
            break;
        }
        let rva = value as usize - base;
        if rva >= image.len() || !is_code(rva) {
            break;
        }
        out.push(rva);
        at += 8;
    }
    out
}

/// The type descriptors named exactly `mangled` (`.?AVWidget@@`), as rvas:
/// each 8-aligned place whose name field holds `mangled` NUL-terminated and
/// whose spare field (`+8`) is null. A module holds one descriptor per class it
/// uses, so another module that uses the same class holds its own copy.
pub fn type_descriptors(image: &[u8], mangled: &str) -> Vec<usize> {
    let mut want = mangled.as_bytes().to_vec();
    want.push(0);
    let mut out = Vec::new();
    if mangled.is_empty() {
        return out;
    }
    let mut at = 0usize;
    while let Some(found) = image[at..].windows(want.len()).position(|w| w == want) {
        let name = at + found;
        if name >= 16 && (name - 16).is_multiple_of(8) && u64_at(image, name - 8) == Some(0) {
            out.push(name - 16);
        }
        at = name + 1;
    }
    out
}

/// Why [`cast`] found no subobject.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CastError {
    /// The object's class neither is nor derives from the class asked for.
    NotA,
    /// The class is more than one base of the object's class (a non-virtual
    /// diamond), so no single subobject answers.
    Ambiguous,
    /// The object has no MSVC RTTI that could be read: its vtable pointer,
    /// complete object locator or class hierarchy is unreadable or malformed.
    NoRtti,
}

/// The most base classes [`cast`] walks; a longer count is a misread.
const MAX_BASES: u32 = 4096;

/// Where the object at `object` holds its `class` subobject (`class` mangled,
/// `.?AVWidget@@`), from the MSVC x64 RTTI its vtable points at: the object's
/// complete object locator, its class hierarchy, and each base's descriptor
/// and displacement. This is the walk `__RTDynamicCast` makes, without its
/// access check and without needing the C++ runtime.
///
/// `read(address, out)` copies `out.len()` bytes from `address` and returns
/// false when they are not readable; every read goes through it, the object's
/// own included. Classes compare by mangled name, as the C++ runtime compares
/// them, so a class whose descriptor another module holds still matches.
/// Virtual bases are followed through the object's vbtable.
pub fn cast(
    read: &mut dyn FnMut(usize, &mut [u8]) -> bool,
    object: usize,
    class: &str,
) -> Result<usize, CastError> {
    let vtable = word(read, object).ok_or(CastError::NoRtti)?;
    let locator = word(read, vtable.wrapping_sub(8)).ok_or(CastError::NoRtti)?;
    let mut record = [0u8; 24];
    if !read(locator, &mut record) {
        return Err(CastError::NoRtti);
    }
    let field = |n: usize| u32::from_le_bytes(record[n * 4..n * 4 + 4].try_into().unwrap());
    let (signature, offset, cd_offset, hierarchy, this) =
        (field(0), field(1), field(2), field(4), field(5));
    if signature != 1 || (this as usize) > locator {
        return Err(CastError::NoRtti);
    }
    let base = locator - this as usize;
    let mut complete = object.wrapping_sub(offset as usize);
    // The C++ runtime's `FindCompleteObject` subtracts the construction
    // displacement stored `cd_offset` bytes before the subobject.
    if cd_offset != 0 {
        let adjust = int(read, object.wrapping_sub(cd_offset as usize)).ok_or(CastError::NoRtti)?;
        complete = complete.wrapping_sub(adjust as isize as usize);
    }
    let count = int(read, base + hierarchy as usize + 8).ok_or(CastError::NoRtti)? as u32;
    let array = int(read, base + hierarchy as usize + 12).ok_or(CastError::NoRtti)? as u32;
    if count > MAX_BASES {
        return Err(CastError::NoRtti);
    }
    let mut want = class.as_bytes().to_vec();
    want.push(0);
    let mut name = vec![0u8; want.len()];
    let mut found: Vec<usize> = Vec::new();
    for n in 0..count as usize {
        let entry = int(read, base + array as usize + n * 4).ok_or(CastError::NoRtti)? as u32;
        let mut descriptor = [0u8; 20];
        if !read(base + entry as usize, &mut descriptor) {
            return Err(CastError::NoRtti);
        }
        let field = |n: usize| i32::from_le_bytes(descriptor[n * 4..n * 4 + 4].try_into().unwrap());
        let type_descriptor = field(0) as u32 as usize;
        // a name that is shorter than `class` and ends where memory does reads
        // as unreadable: not this class
        if !read(base + type_descriptor + 16, &mut name) || name != want {
            continue;
        }
        let (member, vbptr, vbase) = (field(2), field(3), field(4));
        let mut at = complete;
        if vbptr >= 0 {
            at = at.wrapping_add(vbptr as isize as usize);
            let table = word(read, at).ok_or(CastError::NoRtti)?;
            let adjust =
                int(read, table.wrapping_add(vbase as isize as usize)).ok_or(CastError::NoRtti)?;
            at = at.wrapping_add(adjust as isize as usize);
        }
        let at = at.wrapping_add(member as isize as usize);
        if !found.contains(&at) {
            found.push(at);
        }
    }
    match found[..] {
        [] => Err(CastError::NotA),
        [at] => Ok(at),
        _ => Err(CastError::Ambiguous),
    }
}

/// The pointer-sized word at `at`, through `read`.
fn word(read: &mut dyn FnMut(usize, &mut [u8]) -> bool, at: usize) -> Option<usize> {
    let mut b = [0u8; 8];
    read(at, &mut b).then(|| u64::from_le_bytes(b) as usize)
}

/// The `i32` at `at`, through `read`.
fn int(read: &mut dyn FnMut(usize, &mut [u8]) -> bool, at: usize) -> Option<i32> {
    let mut b = [0u8; 4];
    read(at, &mut b).then(|| i32::from_le_bytes(b))
}

fn u32_at(image: &[u8], at: usize) -> Option<u32> {
    image
        .get(at..at + 4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
}

fn u64_at(image: &[u8], at: usize) -> Option<u64> {
    image
        .get(at..at + 8)
        .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in module with one class, `.?AVWidget@@`, its locator and a
    /// three-method vtable. `text` is where the walk treats pointers as code.
    fn stand_in() -> (Vec<u8>, usize) {
        const BASE: usize = 0x1800_0000;
        const TEXT: std::ops::Range<usize> = 0x1000..0x2000;
        let mut image = vec![0u8; 0x3000];
        // a few executable bytes for the method targets
        image[TEXT][..0x40].fill(0xcc);
        let descriptor = 0x2000;
        image[descriptor + 16..descriptor + 16 + 12].copy_from_slice(b".?AVWidget@@");
        let locator = 0x2100;
        image[locator..locator + 4].copy_from_slice(&0u32.to_le_bytes());
        image[locator + 12..locator + 16].copy_from_slice(&(descriptor as u32).to_le_bytes());
        let methods_at = 0x2208;
        let pointer = ((BASE + locator) as u64).to_le_bytes();
        image[0x2200..0x2208].copy_from_slice(&pointer);
        for (n, method) in [0x1000usize, 0x1010, 0x1020].into_iter().enumerate() {
            let pointer = ((BASE + method) as u64).to_le_bytes();
            image[methods_at + n * 8..methods_at + n * 8 + 8].copy_from_slice(&pointer);
        }
        (image, BASE)
    }

    #[test]
    fn finds_a_class_and_its_methods() {
        let (image, base) = stand_in();
        let is_code = |rva: usize| (0x1000..0x2000).contains(&rva);
        let found = find(&image, base, "Widget", &is_code);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].mangled, ".?AVWidget@@");
        assert_eq!(found[0].locator, 0x2100);
        assert_eq!(found[0].methods, vec![0x1000, 0x1010, 0x1020]);
        assert_eq!(method(&image, base, "Widget", 1, &is_code), Some(0x1010));
        assert_eq!(method(&image, base, "Widget", 3, &is_code), None);
        assert!(find(&image, base, "Nothing", &is_code).is_empty());
    }

    #[test]
    fn a_template_name_runs_to_its_nul() {
        let (mut image, base) = stand_in();
        let name = b".?AV?$Box@VWidget@@@@\0";
        image[0x2010..0x2010 + 12].fill(0);
        image[0x2010..0x2010 + name.len()].copy_from_slice(name);
        let is_code = |rva: usize| (0x1000..0x2000).contains(&rva);
        let found = find(&image, base, ".?AV?$Box@VWidget@@@@", &is_code);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].mangled, ".?AV?$Box@VWidget@@@@");
    }

    #[test]
    fn a_method_off_the_code_stops_the_walk() {
        let (mut image, base) = stand_in();
        // the middle slot points outside .text, so only the first is a method
        let outside = ((base + 0x2fff) as u64).to_le_bytes();
        image[0x2210..0x2218].copy_from_slice(&outside);
        let is_code = |rva: usize| (0x1000..0x2000).contains(&rva);
        let found = find(&image, base, "Widget", &is_code);
        assert_eq!(found[0].methods, vec![0x1000]);
    }

    #[test]
    fn finds_type_descriptors_by_exact_name() {
        let (mut image, _) = stand_in();
        assert_eq!(type_descriptors(&image, ".?AVWidget@@"), vec![0x2000]);
        // a prefix, a bare name and an empty name are not the class
        assert!(type_descriptors(&image, ".?AVWidget@").is_empty());
        assert!(type_descriptors(&image, "Widget").is_empty());
        assert!(type_descriptors(&image, "").is_empty());
        // the same text off the 8-byte grid, or after a non-null spare field,
        // is a string, not a descriptor
        image[0x2a03..0x2a03 + 13].copy_from_slice(b".?AVWidget@@\0");
        image[0x2b10..0x2b10 + 13].copy_from_slice(b".?AVWidget@@\0");
        image[0x2b08] = 1;
        assert_eq!(type_descriptors(&image, ".?AVWidget@@"), vec![0x2000]);
    }

    const BASE: usize = 0x1800_0000;

    fn put32(image: &mut [u8], at: usize, value: i32) {
        image[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn put64(image: &mut [u8], at: usize, value: usize) {
        image[at..at + 8].copy_from_slice(&(value as u64).to_le_bytes());
    }

    /// The live memory of a module whose classes are
    /// `A`, `B`, `D : A, B`, `X : A`, `Y : A`, `E : X, Y` (two `A`s) and
    /// `V : virtual A`, with one object of each of `D`, `E` and `V`. Returns
    /// the memory and the objects' rvas.
    fn hierarchy() -> (Vec<u8>, [usize; 3]) {
        let mut image = vec![0u8; 0x4000];
        let names = ["A", "B", "D", "X", "Y", "E", "V"];
        let descriptor =
            |class: &str| 0x100 + 0x40 * names.iter().position(|n| *n == class).unwrap();
        for class in names {
            let name = format!(".?AV{class}@@");
            let at = descriptor(class) + 16;
            image[at..at + name.len()].copy_from_slice(name.as_bytes());
        }
        // base class descriptors: (class, mdisp, pdisp, vdisp)
        let mut next = 0x400;
        let mut bases = |image: &mut Vec<u8>, list: &[(&str, i32, i32, i32)]| {
            let chd = next;
            put32(image, chd + 8, list.len() as i32);
            put32(image, chd + 12, (chd + 16) as i32);
            for (n, &(class, member, vbptr, vbase)) in list.iter().enumerate() {
                let bcd = chd + 0x40 + n * 0x20;
                put32(image, chd + 16 + n * 4, bcd as i32);
                put32(image, bcd, descriptor(class) as i32);
                put32(image, bcd + 8, member);
                put32(image, bcd + 12, vbptr);
                put32(image, bcd + 16, vbase);
            }
            next += 0x200;
            chd
        };
        let d = bases(
            &mut image,
            &[("D", 0, -1, 0), ("A", 0, -1, 0), ("B", 8, -1, 0)],
        );
        let e = bases(
            &mut image,
            &[
                ("E", 0, -1, 0),
                ("X", 0, -1, 0),
                ("A", 0, -1, 0),
                ("Y", 16, -1, 0),
                ("A", 16, -1, 0),
            ],
        );
        let v = bases(&mut image, &[("V", 0, -1, 0), ("A", 0, 8, 4)]);
        // complete object locators and the vtables that point at them:
        // (class, offset, cdOffset, hierarchy)
        let mut vtables = Vec::new();
        for (n, &(class, offset, cd, chd)) in [
            ("D", 0, 0, d),
            ("D", 8, 0, d),
            ("E", 0, 0, e),
            ("V", 0, 0, v),
            ("V", 0, 4, v),
        ]
        .iter()
        .enumerate()
        {
            let locator = 0x1800 + n * 0x40;
            put32(&mut image, locator, 1);
            put32(&mut image, locator + 4, offset);
            put32(&mut image, locator + 8, cd);
            put32(&mut image, locator + 12, descriptor(class) as i32);
            put32(&mut image, locator + 16, chd as i32);
            put32(&mut image, locator + 20, locator as i32);
            let vtable = 0x1c08 + n * 0x40;
            put64(&mut image, vtable - 8, BASE + locator);
            vtables.push(vtable);
        }
        // D: A (and D) at +0, B at +8
        let (d, e, v) = (0x3000, 0x3100, 0x3200);
        put64(&mut image, d, BASE + vtables[0]);
        put64(&mut image, d + 8, BASE + vtables[1]);
        put64(&mut image, e, BASE + vtables[2]);
        // V: vbptr at +8, its vbtable puts the virtual A at +24; that A's
        // vtable finds V through the displacement stored just before it
        put64(&mut image, v, BASE + vtables[3]);
        put64(&mut image, v + 8, BASE + 0x3800);
        put32(&mut image, 0x3804, 16);
        put32(&mut image, v + 20, 24);
        put64(&mut image, v + 24, BASE + vtables[4]);
        (image, [d, e, v])
    }

    fn cast_in(image: &[u8], object: usize, class: &str) -> Result<usize, CastError> {
        let mut read = |at: usize, out: &mut [u8]| match at.checked_sub(BASE) {
            Some(rva) if rva + out.len() <= image.len() => {
                out.copy_from_slice(&image[rva..rva + out.len()]);
                true
            }
            _ => false,
        };
        cast(&mut read, BASE + object, class).map(|at| at - BASE)
    }

    #[test]
    fn casts_to_bases_through_the_complete_object() {
        let (image, [d, ..]) = hierarchy();
        assert_eq!(cast_in(&image, d, ".?AVD@@"), Ok(d));
        assert_eq!(cast_in(&image, d, ".?AVA@@"), Ok(d));
        assert_eq!(cast_in(&image, d, ".?AVB@@"), Ok(d + 8));
        // from the B subobject back down and across
        assert_eq!(cast_in(&image, d + 8, ".?AVD@@"), Ok(d));
        assert_eq!(cast_in(&image, d + 8, ".?AVA@@"), Ok(d));
        assert_eq!(cast_in(&image, d, ".?AVE@@"), Err(CastError::NotA));
        assert_eq!(cast_in(&image, d, ".?AVA@"), Err(CastError::NotA));
    }

    #[test]
    fn a_repeated_base_is_ambiguous() {
        let (image, [_, e, _]) = hierarchy();
        assert_eq!(cast_in(&image, e, ".?AVX@@"), Ok(e));
        assert_eq!(cast_in(&image, e, ".?AVY@@"), Ok(e + 16));
        assert_eq!(cast_in(&image, e, ".?AVA@@"), Err(CastError::Ambiguous));
    }

    #[test]
    fn follows_virtual_bases_and_constructor_displacements() {
        let (image, [_, _, v]) = hierarchy();
        assert_eq!(cast_in(&image, v, ".?AVA@@"), Ok(v + 24));
        // the virtual A's locator names V through cdOffset
        assert_eq!(cast_in(&image, v + 24, ".?AVV@@"), Ok(v));
        // the runtime subtracts the displacement, whatever its sign
        let mut image = image;
        put32(&mut image, v + 20, -8);
        assert_eq!(cast_in(&image, v + 24, ".?AVV@@"), Ok(v + 32));
    }

    #[test]
    fn an_object_without_rtti_says_so() {
        let (mut image, [d, ..]) = hierarchy();
        // no vtable, a vtable outside memory, and a locator without its signature
        assert_eq!(cast_in(&image, 0x3f00, ".?AVA@@"), Err(CastError::NoRtti));
        assert_eq!(cast_in(&image, 0x5000, ".?AVA@@"), Err(CastError::NoRtti));
        put32(&mut image, 0x1800, 0);
        assert_eq!(cast_in(&image, d, ".?AVA@@"), Err(CastError::NoRtti));
    }
}
