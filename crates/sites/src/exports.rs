//! Functions and data a module exports by name.
//!
//! An export survives any build that keeps it: the linker writes the name and
//! its rva into the module's export directory, so a plugin that needs an
//! exported function (`world2.dll` exports its C++ classes' members and
//! vtables under their decorated names) asks for the name instead of carrying
//! a signature. [`Image::export`] reads the same table `GetProcAddress` does,
//! so it works on a DLL mapped from disk as well as on a running module.
//!
//! A forwarded export names a function in another module instead of an rva in
//! this one; [`Image::export`] reports it as an error rather than following it.

use crate::Image;

/// The export directory's index among the optional header's data directories.
pub(crate) const EXPORT_DIRECTORY: usize = 0;

impl Image<'_> {
    /// The rva of the function or data `name` is exported as. `name` is the
    /// exact export name, decorated for a C++ symbol (`??0Class@@QEAA@XZ`).
    /// An image without an export directory, a name it does not export, and
    /// an export forwarded to another module are errors naming the export.
    pub fn export(&self, name: &str) -> Result<usize, String> {
        let directory = self
            .data_directory(EXPORT_DIRECTORY)
            .ok_or_else(|| format!("{name}: the module has no export table"))?;
        let field = |offset: usize| {
            self.u32(directory.start + offset)
                .map(|v| v as usize)
                .ok_or_else(|| format!("{name}: the export table is truncated"))
        };
        let functions = field(0x1c)?;
        let function_count = field(0x14)?;
        let names = field(0x20)?;
        let ordinals = field(0x24)?;
        let name_count = field(0x18)?;
        for i in 0..name_count {
            let Some(text) = self
                .u32(names + i * 4)
                .and_then(|rva| self.c_str(rva as usize))
            else {
                continue;
            };
            if text != name.as_bytes() {
                continue;
            }
            let index = self
                .image
                .get(ordinals + i * 2..ordinals + i * 2 + 2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]) as usize)
                .filter(|&index| index < function_count)
                .ok_or_else(|| format!("{name}: the export table is truncated"))?;
            let rva = self
                .u32(functions + index * 4)
                .map(|v| v as usize)
                .ok_or_else(|| format!("{name}: the export table is truncated"))?;
            if directory.contains(&rva) {
                return Err(format!("{name} is forwarded to another module"));
            }
            if rva == 0 || rva >= self.image.len() {
                return Err(format!("{name} points outside the module"));
            }
            return Ok(rva);
        }
        Err(format!("{name} is not exported"))
    }

    /// The bytes of the NUL-terminated string at `rva`, without the NUL, or
    /// `None` when the image ends first.
    fn c_str(&self, rva: usize) -> Option<&[u8]> {
        let rest = self.image.get(rva..)?;
        rest.iter().position(|&b| b == 0).map(|end| &rest[..end])
    }
}

#[cfg(test)]
mod tests {
    use crate::{Image, DATA_DIRECTORIES, PE32_PLUS};

    /// A PE32+ image of 0x1000 bytes whose export directory at 0x800 exports
    /// `exports`, each (name, rva), and spans `0x800..0x800 + size`.
    fn image(exports: &[(&str, u32)], size: u32) -> Vec<u8> {
        let mut image = vec![0u8; 0x1000];
        let put = |image: &mut [u8], at: usize, value: u32| {
            image[at..at + 4].copy_from_slice(&value.to_le_bytes())
        };
        let pe = 0x40;
        put(&mut image, 0x3c, pe as u32);
        image[pe..pe + 4].copy_from_slice(b"PE\0\0");
        let optional = pe + 24;
        image[optional..optional + 2].copy_from_slice(&PE32_PLUS.to_le_bytes());
        put(&mut image, optional + DATA_DIRECTORIES, 0x800);
        put(&mut image, optional + DATA_DIRECTORIES + 4, size);
        let (functions, names, ordinals, mut text) = (0x840, 0x880, 0x8c0, 0x900);
        put(&mut image, 0x814, exports.len() as u32);
        put(&mut image, 0x818, exports.len() as u32);
        put(&mut image, 0x81c, functions);
        put(&mut image, 0x820, names);
        put(&mut image, 0x824, ordinals);
        for (i, &(name, rva)) in exports.iter().enumerate() {
            put(&mut image, functions as usize + i * 4, rva);
            put(&mut image, names as usize + i * 4, text);
            image[ordinals as usize + i * 2] = i as u8;
            image[text as usize..text as usize + name.len()].copy_from_slice(name.as_bytes());
            text += name.len() as u32 + 1;
        }
        image
    }

    #[test]
    fn exports_resolve_by_exact_name() {
        let bytes = image(
            &[
                ("??0Aim@@QEAA@XZ", 0x400),
                ("Aim", 0x480),
                ("Forward", 0x950),
                ("Far", 0x2000),
            ],
            0x200,
        );
        let image = Image {
            image: &bytes,
            base: 0,
        };
        assert_eq!(image.export("??0Aim@@QEAA@XZ"), Ok(0x400));
        assert_eq!(image.export("Aim"), Ok(0x480));
        assert_eq!(image.export("Ai"), Err("Ai is not exported".into()));
        assert_eq!(
            image.export("Forward"),
            Err("Forward is forwarded to another module".into())
        );
        assert_eq!(
            image.export("Far"),
            Err("Far points outside the module".into())
        );
        let headerless = Image {
            image: &[0u8; 64],
            base: 0,
        };
        assert_eq!(
            headerless.export("Aim"),
            Err("Aim: the module has no export table".into())
        );
    }
}
