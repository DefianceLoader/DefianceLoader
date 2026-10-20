//! Functions by their unwind data, and the direct calls between them.
//!
//! An x64 module lists every function that touches the stack in its exception
//! directory (`.pdata`): one `RUNTIME_FUNCTION` per code range, sorted by
//! start. [`Image::function_of`] reads that table, so a site found anywhere in
//! a function leads to the function's own start, and [`Image::calls_to`] and
//! [`Image::first_call_matching`] find direct `call rel32` sites without a
//! signature for each caller.
//!
//! # Chained and split entries
//!
//! MSVC gives a function more than one entry when it moves part of the body
//! away (a cold block placed after the hot code, or a shrink-wrapped prologue
//! that saves registers late). Each extra entry's unwind data is *chained*: it
//! carries `UNW_FLAG_CHAININFO` and names its parent entry. An entry whose
//! unwind rva has its low bit set is *indirect*: it names another entry to use
//! in its place. [`Function`] reports both views: `begin`..`end` is the one
//! entry that covers the rva, and `entry` is where the chain ends, the start of
//! the function whose prologue runs first. A plugin that hooks the function
//! uses `entry`; one that walks the code around a site stays within
//! `begin`..`end`. Leaf functions that never touch the stack have no entry, so
//! they have no [`Function`].

use crate::{code_ranges, Image};
use core::ops::Range;

/// The size of one `RUNTIME_FUNCTION`: begin, end and unwind info rvas.
const ENTRY_LEN: usize = 12;
/// The exception directory's index among the optional header's data
/// directories.
const EXCEPTION_DIRECTORY: usize = 3;
/// `UNWIND_INFO` flag: the entry's unwind data continues in a parent entry.
const UNW_FLAG_CHAININFO: u8 = 0x4;
/// How many chained or indirect links [`Image::function_of`] follows before it
/// treats the chain as corrupt. MSVC chains are one or two links deep.
const MAX_CHAIN: usize = 32;

/// The function around an rva, from the module's unwind table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Function {
    /// The first rva of the unwind entry that covers the rva.
    pub begin: usize,
    /// One past the last rva of that entry.
    pub end: usize,
    /// The start of the function the entry belongs to: `begin` for an
    /// unchained entry, else the first entry's start at the end of its chain.
    pub entry: usize,
}

impl Image<'_> {
    /// The function whose unwind entry covers `rva`, or `None` when no entry
    /// does (a leaf function, data, or an image without an exception
    /// directory) or when its chain is broken. See the module documentation
    /// for chained entries.
    pub fn function_of(&self, rva: usize) -> Option<Function> {
        let table = self.unwind_table()?;
        let count = table.len() / ENTRY_LEN;
        let begin_of = |i: usize| self.u32(table.start + i * ENTRY_LEN).map(|v| v as usize);
        // The first entry that starts after `rva`; the one before it is the
        // only one that can cover it.
        let (mut low, mut high) = (0, count);
        while low < high {
            let mid = low + (high - low) / 2;
            if begin_of(mid)? <= rva {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        let at = table.start + low.checked_sub(1)? * ENTRY_LEN;
        let (begin, end, _) = self.runtime_function(at)?;
        if rva >= end {
            return None;
        }
        Some(Function {
            begin,
            end,
            entry: self.chain_entry(at)?,
        })
    }

    /// The rvas of every `call rel32` to `target` that starts in `within`
    /// (default: every executable section), ascending.
    ///
    /// It reads bytes, not instructions: an `e8` byte inside another
    /// instruction whose next four bytes happen to reach `target` counts too.
    /// Check each hit with [`Image::function_of`] or the bytes around it before
    /// writing there.
    pub fn calls_to(&self, target: usize, within: Option<Range<usize>>) -> Vec<usize> {
        self.calls(within)
            .filter(|&(_, to)| to == target)
            .map(|(call, _)| call)
            .collect()
    }

    /// The first `call rel32` starting in `within` (default: every executable
    /// section) whose target's code starts with `pattern`, as (call rva,
    /// target rva). `pattern` is a parsed signature
    /// ([`crate::pattern::parse`]), so wildcards work.
    pub fn first_call_matching(
        &self,
        within: Option<Range<usize>>,
        pattern: &[Option<u8>],
    ) -> Option<(usize, usize)> {
        self.calls(within).find(|&(_, target)| {
            target
                .checked_add(pattern.len())
                .and_then(|end| self.image.get(target..end))
                .is_some_and(|code| {
                    pattern
                        .iter()
                        .zip(code)
                        .all(|(p, &b)| p.is_none_or(|p| p == b))
                })
        })
    }

    /// (call rva, target rva) of every `e8 rel32` starting in `within`, in
    /// order, whose displacement lies in the image.
    fn calls(&self, within: Option<Range<usize>>) -> impl Iterator<Item = (usize, usize)> + '_ {
        let ranges = match within {
            Some(range) => vec![(range.start, range.end)],
            None => code_ranges(self.image),
        };
        ranges.into_iter().flat_map(move |(start, end)| {
            let end = end.min(self.image.len());
            let start = start.min(end);
            self.image[start..end]
                .iter()
                .enumerate()
                .filter(|&(_, &b)| b == 0xe8)
                .filter_map(move |(i, _)| {
                    let call = start + i;
                    Some((call, self.branch_target(call)?))
                })
        })
    }

    /// The exception directory's byte range, whole entries only.
    fn unwind_table(&self) -> Option<Range<usize>> {
        let table = self.data_directory(EXCEPTION_DIRECTORY)?;
        Some(table.start..table.end - table.len() % ENTRY_LEN)
    }

    /// The (begin, end, unwind) rvas of the `RUNTIME_FUNCTION` at `at`.
    fn runtime_function(&self, at: usize) -> Option<(usize, usize, usize)> {
        let begin = self.u32(at)? as usize;
        let end = self.u32(at + 4)? as usize;
        let unwind = self.u32(at + 8)? as usize;
        (begin < end).then_some((begin, end, unwind))
    }

    /// The begin rva of the entry at the end of the chain that starts with the
    /// `RUNTIME_FUNCTION` at `at`.
    fn chain_entry(&self, mut at: usize) -> Option<usize> {
        for _ in 0..MAX_CHAIN {
            let (begin, _, unwind) = self.runtime_function(at)?;
            if unwind & 1 != 0 {
                at = unwind - 1;
                continue;
            }
            let header = self.image.get(unwind..unwind.checked_add(4)?)?;
            if (header[0] >> 3) & UNW_FLAG_CHAININFO == 0 {
                return Some(begin);
            }
            let codes = (header[2] as usize + 1) & !1;
            at = unwind + 4 + codes * 2;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DATA_DIRECTORIES, PE32_PLUS};

    /// A PE32+ image of `len` bytes with one executable section over `code`
    /// and an exception directory over `entries`, each (begin, end, unwind),
    /// written at `pdata`.
    fn image(len: usize, code: Range<usize>, pdata: usize, entries: &[(u32, u32, u32)]) -> Vec<u8> {
        let mut image = vec![0u8; len];
        let put = |image: &mut [u8], at: usize, value: u32| {
            image[at..at + 4].copy_from_slice(&value.to_le_bytes())
        };
        let pe = 0x40;
        put(&mut image, 0x3c, pe as u32);
        image[pe..pe + 4].copy_from_slice(b"PE\0\0");
        image[pe + 6..pe + 8].copy_from_slice(&1u16.to_le_bytes());
        let optional_size = 240u16;
        image[pe + 20..pe + 22].copy_from_slice(&optional_size.to_le_bytes());
        let optional = pe + 24;
        image[optional..optional + 2].copy_from_slice(&PE32_PLUS.to_le_bytes());
        let directory = optional + DATA_DIRECTORIES + EXCEPTION_DIRECTORY * 8;
        put(&mut image, directory, pdata as u32);
        put(
            &mut image,
            directory + 4,
            (entries.len() * ENTRY_LEN) as u32,
        );
        let section = optional + optional_size as usize;
        put(&mut image, section + 8, (code.end - code.start) as u32);
        put(&mut image, section + 12, code.start as u32);
        put(&mut image, section + 36, 0x6000_0020);
        for (i, &(begin, end, unwind)) in entries.iter().enumerate() {
            let at = pdata + i * ENTRY_LEN;
            put(&mut image, at, begin);
            put(&mut image, at + 4, end);
            put(&mut image, at + 8, unwind);
        }
        image
    }

    #[test]
    fn functions_follow_chained_and_indirect_entries() {
        // 0x400..0x440 is a function, 0x480..0x490 its chained cold part,
        // 0x4a0..0x4b0 an indirect entry naming the cold part, 0x4c0..0x4d0 a
        // chain that loops.
        let pdata = 0x800;
        let mut bytes = image(
            0x1000,
            0x400..0x600,
            pdata,
            &[
                (0x400, 0x440, 0x900),
                (0x480, 0x490, 0x910),
                (0x4a0, 0x4b0, (pdata + ENTRY_LEN + 1) as u32),
                (0x4c0, 0x4d0, 0x930),
            ],
        );
        bytes[0x900] = 1;
        // version 1, chained, two codes: the parent follows them at +8
        bytes[0x910..0x914].copy_from_slice(&[1 | (UNW_FLAG_CHAININFO << 3), 0, 2, 0]);
        bytes[0x918..0x924].copy_from_slice(&[0, 4, 0, 0, 0x40, 4, 0, 0, 0, 9, 0, 0]);
        // one code, padded to two; its parent is itself
        bytes[0x930..0x934].copy_from_slice(&[1 | (UNW_FLAG_CHAININFO << 3), 0, 1, 0]);
        bytes[0x938..0x944].copy_from_slice(&[0xc0, 4, 0, 0, 0xd0, 4, 0, 0, 0x30, 9, 0, 0]);
        let image = Image {
            image: &bytes,
            base: 0,
        };
        let function = |begin, end, entry| Some(Function { begin, end, entry });
        assert_eq!(image.function_of(0x400), function(0x400, 0x440, 0x400));
        assert_eq!(image.function_of(0x43f), function(0x400, 0x440, 0x400));
        assert_eq!(image.function_of(0x440), None);
        assert_eq!(image.function_of(0x3ff), None);
        assert_eq!(image.function_of(0x485), function(0x480, 0x490, 0x400));
        assert_eq!(image.function_of(0x4a0), function(0x4a0, 0x4b0, 0x400));
        assert_eq!(image.function_of(0x4c0), None);
        assert_eq!(image.function_of(0x4d0), None);
        let headerless = Image {
            image: &[0u8; 64],
            base: 0,
        };
        assert_eq!(headerless.function_of(0), None);
    }

    #[test]
    fn calls_are_found_by_target_and_by_the_target_code() {
        let mut bytes = image(0x1000, 0x400..0x600, 0x800, &[]);
        let call = |bytes: &mut [u8], at: usize, target: usize| {
            bytes[at] = 0xe8;
            let rel = target as i64 - (at as i64 + 5);
            bytes[at + 1..at + 5].copy_from_slice(&(rel as i32).to_le_bytes());
        };
        call(&mut bytes, 0x410, 0x500);
        call(&mut bytes, 0x420, 0x500);
        call(&mut bytes, 0x430, 0x540);
        call(&mut bytes, 0x700, 0x500); // outside the code section
        bytes[0x500..0x502].copy_from_slice(&[0x40, 0x53]);
        bytes[0x540..0x542].copy_from_slice(&[0x48, 0x89]);
        let image = Image {
            image: &bytes,
            base: 0,
        };
        assert_eq!(image.calls_to(0x500, None), vec![0x410, 0x420]);
        assert_eq!(
            image.calls_to(0x500, Some(0x411..0x800)),
            vec![0x420, 0x700]
        );
        assert_eq!(
            image.calls_to(0x500, Some(0x420..0x420)),
            Vec::<usize>::new()
        );
        assert_eq!(
            image.calls_to(0x500, Some(0xffe..usize::MAX)),
            Vec::<usize>::new()
        );
        let parse = |text| crate::pattern::parse(text).unwrap();
        assert_eq!(
            image.first_call_matching(None, &parse("48 ??")),
            Some((0x430, 0x540))
        );
        assert_eq!(
            image.first_call_matching(Some(0x400..0x430), &parse("40 53")),
            Some((0x410, 0x500))
        );
        assert_eq!(
            image.first_call_matching(Some(0x400..0x430), &parse("48 89")),
            None
        );
    }
}
