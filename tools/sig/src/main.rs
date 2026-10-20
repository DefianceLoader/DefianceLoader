//! `defiance-sig`: write and check the byte signatures a plugin's `sites.rs`
//! resolves its sites by (see `plugins/cover-markers/src/sites.rs`).
//!
//! ```text
//! defiance-sig make <dll> <rva> [--rust NAME]
//! defiance-sig merge <dll>=<rva>... [--rust NAME]
//! defiance-sig check <dll>... (<sig> | --file <sigs.txt>)
//! ```
//!
//! `make` prints the shortest window of whole instructions around `rva`,
//! masked (rel32 branch displacements and RIP displacements wildcarded,
//! everything else fixed), that matches exactly once in the DLL's mapped image
//! and lands on `rva`. `merge` does that across several builds of one DLL: one
//! signature for the builds whose code agrees, one per group where it differs,
//! and the alternatives together must find exactly each build's site. Both
//! print `<sig>  at <offset of the site in the sig>`, one line per signature.
//! `check` prints how often each signature occurs in each DLL, and exits 0
//! only when every count is 1.
//!
//! The search rules (sizes, how far back a window may start, how builds are
//! grouped) are `tools/site_signatures.py`'s; `tools/test_defiance_sig.py`
//! checks that both give the same answers on the builds in `bin/`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use defiance_sites::{pattern, pe, scan};
use iced_x86::{Decoder, DecoderOptions, Instruction, OpKind, Register};

/// The longest signature written, in bytes.
const MAX_BYTES: usize = 256;
/// A pattern shorter than this matches somewhere else once its own site changes.
const MIN_BYTES: usize = 24;
/// How many instructions before the site a window may start, for a site whose
/// own bytes are not unique.
const MAX_BEFORE: usize = 24;
/// How many instructions after the site a window may end.
const MAX_AFTER: usize = 199;
/// `check` lists the hits of a signature that occurs at most this often.
const LIST_HITS: usize = 16;

/// A DLL mapped as the loader maps it, with its `.pdata` function table.
struct Module {
    name: String,
    image: Vec<u8>,
    /// Sorted (start, end) rvas of the RUNTIME_FUNCTIONs.
    functions: Vec<(usize, usize)>,
}

impl Module {
    fn load(path: &Path) -> Result<Module, String> {
        let image = pe::map(path)?.image;
        let functions = functions(&image);
        Ok(Module {
            name: path.display().to_string(),
            image,
            functions,
        })
    }

    /// The `.pdata` function containing `rva`.
    fn function_of(&self, rva: usize) -> Option<(usize, usize)> {
        let i = self.functions.partition_point(|&(s, _)| s <= rva);
        let (s, e) = *self.functions.get(i.checked_sub(1)?)?;
        (s <= rva && rva < e).then_some((s, e))
    }

    /// Every start of `text` in the image, overlapping matches included.
    fn hits(&self, text: &str) -> Vec<usize> {
        scan::scan(&self.image, &pattern::parse(text).unwrap_or_default())
    }
}

/// The RUNTIME_FUNCTIONs of a mapped PE32+ image: the exception directory
/// (data directory 3) holds 12-byte (start, end, unwind) entries.
fn functions(image: &[u8]) -> Vec<(usize, usize)> {
    let u32_at = |o: usize| {
        image
            .get(o..o + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    };
    let Some(pe) = u32_at(0x3c) else {
        return Vec::new();
    };
    let directory = pe + 24 + 112 + 3 * 8;
    let (Some(rva), Some(size)) = (u32_at(directory), u32_at(directory + 4)) else {
        return Vec::new();
    };
    let mut out: Vec<(usize, usize)> = (0..size / 12)
        .filter_map(|i| Some((u32_at(rva + i * 12)?, u32_at(rva + i * 12 + 4)?)))
        .filter(|&(s, e)| s != 0 && e > s)
        .collect();
    out.sort();
    out
}

/// One decoded instruction: its bytes, and which of them a signature keeps.
#[derive(Clone)]
struct Masked {
    bytes: Vec<u8>,
    keep: Vec<bool>,
}

fn masked(code: &[u8], ins: &Instruction, decoder: &Decoder) -> Masked {
    let mut keep = vec![true; code.len()];
    let offsets = decoder.get_constant_offsets(ins);
    let relative = (0..ins.op_count()).any(|i| {
        matches!(
            ins.op_kind(i),
            OpKind::NearBranch16 | OpKind::NearBranch32 | OpKind::NearBranch64
        )
    });
    if relative && offsets.has_immediate() && offsets.immediate_size() == 4 {
        let at = offsets.immediate_offset();
        keep[at..at + 4].fill(false);
    }
    if ins.is_ip_rel_memory_operand() && ins.memory_base() == Register::RIP {
        let at = offsets.displacement_offset();
        keep[at..at + offsets.displacement_size()].fill(false);
    }
    Masked {
        bytes: code.to_vec(),
        keep,
    }
}

fn encode<'a>(parts: impl IntoIterator<Item = &'a Masked>) -> String {
    let mut out = String::new();
    for part in parts {
        for (b, &keep) in part.bytes.iter().zip(&part.keep) {
            if keep {
                out.push_str(&format!("{b:02x}"));
            } else {
                out.push_str("??");
            }
        }
    }
    out
}

/// The instructions of the site's function before `rva` (nearest first) and
/// from `rva` on. Decoding stops at the first byte that is not an instruction.
fn instructions(module: &Module, rva: usize) -> Result<(Vec<Masked>, Vec<Masked>), String> {
    let (start, end) = module
        .function_of(rva)
        .unwrap_or((rva, rva + MAX_BYTES * 2));
    let end = end.max(rva + MAX_BYTES * 2).min(module.image.len());
    let start = start.min(end);
    let code = &module.image[start..end];
    let mut decoder = Decoder::with_ip(64, code, start as u64, DecoderOptions::NONE);
    let mut ins = Instruction::default();
    let (mut pre, mut post) = (Vec::new(), Vec::new());
    while decoder.can_decode() {
        let at = decoder.position();
        decoder.decode_out(&mut ins);
        if ins.is_invalid() {
            break;
        }
        let m = masked(&code[at..at + ins.len()], &ins, &decoder);
        if start + at < rva {
            pre.push(m);
        } else {
            if start + at == rva {
                post.clear();
            } else if post.is_empty() {
                break;
            }
            post.push(m);
        }
    }
    if post.is_empty() {
        return Err(format!(
            "{} {rva:#x} is not an instruction boundary",
            module.name
        ));
    }
    pre.reverse();
    Ok((pre, post))
}

/// A site's decoded neighbourhood.
struct Site<'a> {
    module: &'a Module,
    rva: usize,
    pre: Vec<Masked>,
    post: Vec<Masked>,
}

impl<'a> Site<'a> {
    fn new(module: &'a Module, rva: usize) -> Result<Site<'a>, String> {
        let (pre, post) = instructions(module, rva)?;
        Ok(Site {
            module,
            rva,
            pre,
            post,
        })
    }

    /// `before` instructions before the site and `after` from it, and the
    /// site's offset in that window.
    fn window(&self, before: usize, after: usize) -> Option<(String, usize)> {
        if before > self.pre.len() || after > self.post.len() {
            return None;
        }
        let lead = self.pre[..before].iter().rev();
        let at = self.pre[..before].iter().map(|m| m.bytes.len()).sum();
        Some((encode(lead.chain(&self.post[..after])), at))
    }

    /// The first 24 masked bytes from the site, which builds sharing a
    /// signature share.
    fn head(&self) -> String {
        let mut text = encode(self.post.iter().take(16));
        text.truncate(2 * MIN_BYTES);
        text
    }
}

/// One signature for these sites, or None: the shortest common window unique
/// in each image and landing on each site.
fn group(sites: &[&Site]) -> Option<(String, usize)> {
    for before in 0..=MAX_BEFORE {
        for after in 1..=MAX_AFTER {
            let mut texts = sites.iter().map(|s| s.window(before, after));
            let Some(Some(first)) = texts.next() else {
                break;
            };
            if !texts.all(|t| t.as_ref() == Some(&first)) {
                break;
            }
            let (text, at) = first;
            if text.len() / 2 > MAX_BYTES {
                break;
            }
            if text.len() / 2 < MIN_BYTES {
                continue;
            }
            if sites.iter().all(|s| s.module.hits(&text) == [s.rva - at]) {
                return Some((text, at));
            }
        }
    }
    None
}

/// Whether the signatures together find exactly each site.
fn resolves(sites: &[Site], signatures: &[(String, usize)]) -> bool {
    sites.iter().all(|site| {
        let found: BTreeSet<usize> = signatures
            .iter()
            .flat_map(|(text, at)| site.module.hits(text).into_iter().map(move |h| h + at))
            .collect();
        found.len() == 1 && found.contains(&site.rva)
    })
}

/// Signatures that together resolve every site: one if the builds share the
/// code, else one per group of builds that do.
fn merge(sites: &[Site]) -> Result<Vec<(String, usize)>, String> {
    let mut classes: Vec<(String, Vec<&Site>)> = Vec::new();
    for site in sites {
        let head = site.head();
        match classes.iter_mut().find(|(h, _)| *h == head) {
            Some((_, members)) => members.push(site),
            None => classes.push((head, vec![site])),
        }
    }
    classes.sort_by_key(|a| std::cmp::Reverse(a.1.len()));
    let mut out: Vec<(String, usize)> = Vec::new();
    for (_, same) in &classes {
        if let Some(found) = group(same) {
            out.push(found);
            continue;
        }
        for site in same {
            let found = group(&[site]).ok_or_else(|| {
                format!("{} {:#x}: no unique signature", site.module.name, site.rva)
            })?;
            out.push(found);
        }
    }
    let mut unique = Vec::new();
    for sig in out {
        if !unique.contains(&sig) {
            unique.push(sig);
        }
    }
    if !resolves(sites, &unique) {
        return Err("the signatures find more than their sites".into());
    }
    Ok(unique)
}

/// Every signature's hits in `module`, in order, scanned on all cores.
fn scan_all(module: &Module, signatures: &[String]) -> Vec<Vec<usize>> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let chunk = signatures.len().div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        let jobs: Vec<_> = signatures
            .chunks(chunk)
            .map(|part| {
                scope.spawn(move || part.iter().map(|s| module.hits(s)).collect::<Vec<_>>())
            })
            .collect();
        jobs.into_iter()
            .flat_map(|job| job.join().expect("a scan thread panicked"))
            .collect()
    })
}

fn print(signatures: &[(String, usize)], rust: Option<&str>) {
    match rust {
        Some(name) => {
            let items: Vec<String> = signatures
                .iter()
                .map(|(t, at)| format!("(\"{t}\", {at:#x})"))
                .collect();
            println!("sig(\"{name}\", &[{}])", items.join(", "));
        }
        None => {
            for (text, at) in signatures {
                println!("{text}  at {at:#x}");
            }
        }
    }
}

fn parse_rva(text: &str) -> Result<usize, String> {
    let parsed = match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => usize::from_str_radix(hex, 16),
        None => text.parse(),
    };
    parsed.map_err(|_| format!("`{text}` is not an rva"))
}

/// Splits `--rust NAME` (and `--file PATH`) out of the arguments.
fn option(args: &mut Vec<String>, flag: &str) -> Result<Option<String>, String> {
    let Some(i) = args.iter().position(|a| a == flag) else {
        return Ok(None);
    };
    if i + 1 >= args.len() {
        return Err(format!("{flag} needs a value"));
    }
    let value = args.remove(i + 1);
    args.remove(i);
    Ok(Some(value))
}

const USAGE: &str = "usage:
  defiance-sig make <dll> <rva> [--rust NAME]
  defiance-sig merge <dll>=<rva>... [--rust NAME]
  defiance-sig check <dll>... (<sig> | --file <sigs.txt>)";

fn run(mut args: Vec<String>) -> Result<bool, String> {
    if args.is_empty() {
        return Err(USAGE.into());
    }
    let command = args.remove(0);
    match command.as_str() {
        "make" => {
            let rust = option(&mut args, "--rust")?;
            let [dll, rva] = args.as_slice() else {
                return Err(USAGE.into());
            };
            let module = Module::load(Path::new(dll))?;
            let rva = parse_rva(rva)?;
            let site = Site::new(&module, rva)?;
            let found =
                group(&[&site]).ok_or_else(|| format!("{dll} {rva:#x}: no unique signature"))?;
            print(&[found], rust.as_deref());
            Ok(true)
        }
        "merge" => {
            let rust = option(&mut args, "--rust")?;
            if args.is_empty() {
                return Err(USAGE.into());
            }
            let mut pairs = Vec::new();
            for arg in &args {
                let (dll, rva) = arg
                    .rsplit_once('=')
                    .ok_or_else(|| format!("`{arg}` is not <dll>=<rva>"))?;
                pairs.push((Module::load(Path::new(dll))?, parse_rva(rva)?));
            }
            let sites = pairs
                .iter()
                .map(|(module, rva)| Site::new(module, *rva))
                .collect::<Result<Vec<_>, _>>()?;
            print(&merge(&sites)?, rust.as_deref());
            Ok(true)
        }
        "check" => {
            let file = option(&mut args, "--file")?;
            let signatures: Vec<String> = match &file {
                Some(path) => std::fs::read_to_string(path)
                    .map_err(|e| format!("{path}: {e}"))?
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty() && !l.starts_with('#'))
                    .map(String::from)
                    .collect(),
                None => args.pop().into_iter().collect(),
            };
            if args.is_empty() || signatures.is_empty() {
                return Err(USAGE.into());
            }
            for sig in &signatures {
                pattern::parse(sig)?;
            }
            let mut unique = true;
            for dll in &args {
                let module = Module::load(&PathBuf::from(dll))?;
                for (sig, hits) in signatures.iter().zip(scan_all(&module, &signatures)) {
                    unique &= hits.len() == 1;
                    let mut line = String::new();
                    if file.is_some() {
                        line.push_str(&format!("{sig}  "));
                    }
                    line.push_str(&format!("{dll}: {}", hits.len()));
                    if !hits.is_empty() && hits.len() <= LIST_HITS {
                        let at: Vec<String> = hits.iter().map(|h| format!("{h:#x}")).collect();
                        line.push_str(&format!(" at {}", at.join(", ")));
                    }
                    println!("{line}");
                }
            }
            Ok(unique)
        }
        _ => Err(USAGE.into()),
    }
}

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(code: &[u8]) -> Masked {
        let mut decoder = Decoder::with_ip(64, code, 0x1000, DecoderOptions::NONE);
        let ins = decoder.decode();
        masked(&code[..ins.len()], &ins, &decoder)
    }

    #[test]
    fn masks_rel32_branches_and_rip_displacements() {
        // call rel32
        assert_eq!(encode([&decode(&[0xe8, 1, 2, 3, 4])]), "e8????????");
        // jne rel32
        assert_eq!(encode([&decode(&[0x0f, 0x85, 1, 2, 3, 4])]), "0f85????????");
        // jmp rel8 stays fixed
        assert_eq!(encode([&decode(&[0xeb, 0x10])]), "eb10");
        // mov rax, [rip+disp32]
        assert_eq!(
            encode([&decode(&[0x48, 0x8b, 0x05, 1, 2, 3, 4])]),
            "488b05????????"
        );
        // cmp byte [rip+disp32], imm8: the immediate after it stays fixed
        assert_eq!(
            encode([&decode(&[0x80, 0x3d, 1, 2, 3, 4, 0x07])]),
            "803d????????07"
        );
        // mov rax, [rcx+disp32] stays fixed
        assert_eq!(
            encode([&decode(&[0x48, 0x8b, 0x81, 1, 2, 3, 4])]),
            "488b8101020304"
        );
    }

    #[test]
    fn reads_rvas() {
        assert_eq!(parse_rva("0x12fd30"), Ok(0x12fd30));
        assert_eq!(parse_rva("42"), Ok(42));
        assert!(parse_rva("zz").is_err());
    }
}
