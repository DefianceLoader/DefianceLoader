//! Layout facts read from a pair's own code.
//!
//! A candidate build's units embed its class offsets and vtable slots
//! (`tools/layouts/*.json`) at places no site signature covers, so matching a
//! unit's sites does not show the pair has that build's layout. Each witness
//! is a stock instruction that states one such fact, found by a signature
//! with every class displacement wildcarded (`tools/witnesses.py`): its
//! displacement in the pair is the pair's value for the fact. [`probe`]
//! turns down a candidate whose values the pair's code contradicts.
//!
//! [`probe`]: crate::probe

use std::collections::HashMap;

/// One witnessed fact: the signature that finds the stock instruction and
/// where in the match its displacement is.
pub(crate) struct Witness {
    pub module: &'static str,
    /// The layout key (`mnemonic|base|reference displacement`).
    pub key: &'static str,
    pub pattern: &'static str,
    /// The displacement's offset in the match, and its width in bytes.
    pub disp: usize,
    pub size: u8,
}

include!("witnesses.rs");

/// Each witness's value in `logic` and `game`, in [`WITNESSES`] order: None
/// where its signature does not match exactly once.
pub(crate) fn read(logic: &[u8], game: &[u8]) -> Vec<Option<i32>> {
    let patterns: Vec<_> = WITNESSES
        .iter()
        .map(|w| defiance_core::parse_pattern(w.pattern).ok())
        .collect();
    let mut hits = vec![Vec::new(); WITNESSES.len()];
    for (module, image) in [("logic.dll", logic), ("game.dll", game)] {
        let mine = WITNESSES
            .iter()
            .zip(&patterns)
            .enumerate()
            .filter(|(_, (w, _))| w.module == module)
            .filter_map(|(i, (_, p))| Some((i, p.as_deref()?)));
        for (i, at) in scan_all(image, mine) {
            hits[i].push(at);
        }
    }
    WITNESSES
        .iter()
        .zip(hits)
        .map(|(w, hits)| {
            let image = if w.module == "logic.dll" { logic } else { game };
            let [at] = hits[..] else {
                return None;
            };
            let bytes = image.get(at + w.disp..at + w.disp + usize::from(w.size))?;
            match bytes {
                [b] => Some(i32::from(*b as i8)),
                [a, b, c, d] => Some(i32::from_le_bytes([*a, *b, *c, *d])),
                _ => None,
            }
        })
        .collect()
}

/// Every match of each `(index, pattern)` in `image` as `(index, offset)`,
/// as [`defiance_core::scan::scan`] finds them but in one pass: a pattern
/// whose first four bytes are fixed is tried only where they occur, any
/// other by its own scan. A scan per witness costs seconds on a 20 MB image.
fn scan_all<'p>(
    image: &[u8],
    patterns: impl Iterator<Item = (usize, &'p [Option<u8>])>,
) -> Vec<(usize, usize)> {
    type Pattern<'a> = (usize, &'a [Option<u8>]);
    let mut by_head: HashMap<u32, Vec<Pattern<'p>>> = HashMap::new();
    let mut heads = vec![false; 1 << 16];
    let mut out = Vec::new();
    for (i, pattern) in patterns {
        let head = pattern
            .get(..4)
            .and_then(|h| h.iter().copied().collect::<Option<Vec<u8>>>());
        match head {
            Some(h) => {
                heads[usize::from(u16::from_le_bytes([h[0], h[1]]))] = true;
                by_head
                    .entry(u32::from_le_bytes([h[0], h[1], h[2], h[3]]))
                    .or_default()
                    .push((i, pattern));
            }
            None => out.extend(
                defiance_core::scan::scan(image, pattern)
                    .into_iter()
                    .map(|at| (i, at)),
            ),
        }
    }
    for at in 0..image.len().saturating_sub(3) {
        if !heads[usize::from(u16::from_le_bytes([image[at], image[at + 1]]))] {
            continue;
        }
        let head = u32::from_le_bytes([image[at], image[at + 1], image[at + 2], image[at + 3]]);
        for &(i, pattern) in by_head.get(&head).into_iter().flatten() {
            let fits = image.get(at..at + pattern.len()).is_some_and(|window| {
                pattern
                    .iter()
                    .zip(window)
                    .all(|(p, &b)| p.is_none_or(|p| p == b))
            });
            if fits {
                out.push((i, at));
            }
        }
    }
    out
}

/// `build`'s values, in [`WITNESSES`] order; None for a build the table
/// does not know.
pub(crate) fn values(build: &str) -> Option<&'static [i32]> {
    VALUES
        .iter()
        .find(|(name, _)| *name == build)
        .map(|(_, values)| *values)
}

/// The facts `read` from a pair contradicts in `build`, as
/// "module key: code has X, build Y". Unread facts contradict nothing.
pub(crate) fn disagreements(build: &str, read: &[Option<i32>]) -> Vec<String> {
    let Some(values) = values(build) else {
        return Vec::new();
    };
    WITNESSES
        .iter()
        .zip(values)
        .zip(read)
        .filter_map(|((w, want), got)| match got {
            Some(got) if got != want => Some(format!(
                "{} {}: code has {got:#x}, build {want:#x}",
                w.module, w.key
            )),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_candidate_has_a_value_per_witness() {
        for (build, _) in crate::candidates() {
            let values = values(build).unwrap_or_else(|| panic!("{build} has no values"));
            assert_eq!(values.len(), WITNESSES.len(), "{build}");
        }
        assert!(WITNESSES.iter().all(|w| w.size == 1 || w.size == 4));
    }

    #[test]
    fn the_roster_witness_reads_each_candidates_slot() {
        assert_eq!(WITNESSES[SQUAD_ROSTER].module, "logic.dll");
        for (build, roster_slot) in crate::candidates() {
            assert_eq!(
                values(build).unwrap()[SQUAD_ROSTER] as usize,
                roster_slot,
                "{build}"
            );
        }
    }

    #[test]
    fn only_read_facts_disagree() {
        let reference = values(crate::REFERENCE).unwrap();
        let mut read: Vec<_> = reference.iter().map(|v| Some(*v)).collect();
        assert!(disagreements(crate::REFERENCE, &read).is_empty());
        read[SQUAD_ROSTER] = Some(0x3d0);
        read[usize::from(SQUAD_ROSTER == 0)] = None;
        let found = disagreements(crate::REFERENCE, &read);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].contains("code has 0x3d0, build 0x3b8"),
            "{found:?}"
        );
    }
}
