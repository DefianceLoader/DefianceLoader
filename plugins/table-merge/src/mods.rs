//! The enabled mods, in the order the game's `mods.json` lists them.
//!
//! The game keeps its mod list in
//! `Documents/My Games/Terminator Dark Fate/mods/mods.json`: a JSON array of
//! `{"enabled": bool, "folder": "name", ...}`. game.dll numbers the mods in
//! that order as it reads the file, and where two mods ship the same file the
//! first-listed one's copy is used (seen in game on 2026-10-16 by
//! swapping two mods). Patches follow the same priority.
use core::ffi::c_void;
use std::path::PathBuf;

/// The enabled mods' folder names, in file order.
pub fn enabled(json: &str) -> Result<Vec<String>, String> {
    let mut parser = Parser {
        text: json.as_bytes(),
        at: 0,
    };
    let value = parser.value()?;
    parser.space();
    if parser.at != parser.text.len() {
        return Err(format!("unexpected text at byte {}", parser.at));
    }
    let Value::Array(entries) = value else {
        return Err("mods.json is not a JSON array".into());
    };
    Ok(entries
        .into_iter()
        .filter_map(|entry| {
            let Value::Object(fields) = entry else {
                return None;
            };
            let field = |name: &str| {
                fields
                    .iter()
                    .find(|(key, _)| key == name)
                    .map(|(_, value)| value)
            };
            match (field("enabled"), field("folder")) {
                (Some(Value::Bool(true)), Some(Value::String(folder))) if !folder.is_empty() => {
                    Some(folder.clone())
                }
                _ => None,
            }
        })
        .collect())
}

/// The table name a mod's patch for table `key` loads under: the providers
/// add `.xml`, `.txt` or `.lbox` to it. `None` for a folder name that is not
/// plain ASCII, which the game's ANSI and UTF-8 caches would spell
/// differently.
pub fn patch_name(key: &[u8], folder: &str) -> Option<Vec<u8>> {
    if !folder.is_ascii()
        || folder
            .bytes()
            .any(|b| b.is_ascii_control() || b"/\\:*?\"<>|".contains(&b))
    {
        return None;
    }
    let mut name = key.to_vec();
    name.push(b'.');
    name.extend(folder.to_ascii_lowercase().bytes());
    name.extend_from_slice(b".patch");
    Some(name)
}

/// `Documents/My Games/Terminator Dark Fate/mods/mods.json`, or `None` when
/// Windows does not name a Documents folder.
pub fn mods_json() -> Option<PathBuf> {
    documents().map(|documents| documents.join(r"My Games\Terminator Dark Fate\mods\mods.json"))
}

#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

const FOLDERID_DOCUMENTS: Guid = Guid(
    0xfdd3_9ad0,
    0x238f,
    0x46af,
    [0xad, 0xb4, 0x6c, 0x85, 0x48, 0x03, 0x69, 0xc7],
);

#[link(name = "shell32")]
extern "system" {
    fn SHGetKnownFolderPath(
        id: *const Guid,
        flags: u32,
        token: *mut c_void,
        path: *mut *mut u16,
    ) -> i32;
}

#[link(name = "ole32")]
extern "system" {
    fn CoTaskMemFree(memory: *mut c_void);
}

fn documents() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let mut path = core::ptr::null_mut();
    let result =
        unsafe { SHGetKnownFolderPath(&FOLDERID_DOCUMENTS, 0, core::ptr::null_mut(), &mut path) };
    // The path is allocated even on failure, and must be freed either way.
    let found = (result >= 0 && !path.is_null()).then(|| unsafe {
        let length = (0..).take_while(|&i| *path.add(i) != 0).count();
        PathBuf::from(std::ffi::OsString::from_wide(core::slice::from_raw_parts(
            path, length,
        )))
    });
    unsafe { CoTaskMemFree(path.cast()) };
    found
}

enum Value {
    Null,
    Bool(bool),
    Number,
    String(String),
    Array(Vec<Value>),
    Object(Vec<(String, Value)>),
}

/// A strict JSON reader, enough for `mods.json`; numbers are skipped.
struct Parser<'a> {
    text: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn space(&mut self) {
        while self.text.get(self.at).is_some_and(u8::is_ascii_whitespace) {
            self.at += 1;
        }
    }

    fn error(&self, what: &str) -> String {
        format!("{what} at byte {}", self.at)
    }

    fn eat(&mut self, byte: u8) -> bool {
        self.space();
        let found = self.text.get(self.at) == Some(&byte);
        self.at += usize::from(found);
        found
    }

    fn word(&mut self, word: &[u8], value: Value) -> Result<Value, String> {
        if self.text[self.at..].starts_with(word) {
            self.at += word.len();
            Ok(value)
        } else {
            Err(self.error("unexpected text"))
        }
    }

    fn value(&mut self) -> Result<Value, String> {
        // A UTF-8 byte order mark may lead the file.
        if self.at == 0 && self.text.starts_with(b"\xef\xbb\xbf") {
            self.at = 3;
        }
        self.space();
        match self.text.get(self.at) {
            None => Err(self.error("unexpected end")),
            Some(b'n') => self.word(b"null", Value::Null),
            Some(b't') => self.word(b"true", Value::Bool(true)),
            Some(b'f') => self.word(b"false", Value::Bool(false)),
            Some(b'"') => self.string().map(Value::String),
            Some(b'[') => {
                self.at += 1;
                let mut items = Vec::new();
                if !self.eat(b']') {
                    loop {
                        items.push(self.value()?);
                        if self.eat(b']') {
                            break;
                        }
                        if !self.eat(b',') {
                            return Err(self.error("expected , or ]"));
                        }
                    }
                }
                Ok(Value::Array(items))
            }
            Some(b'{') => {
                self.at += 1;
                let mut fields = Vec::new();
                if !self.eat(b'}') {
                    loop {
                        self.space();
                        let key = self.string()?;
                        if !self.eat(b':') {
                            return Err(self.error("expected :"));
                        }
                        fields.push((key, self.value()?));
                        if self.eat(b'}') {
                            break;
                        }
                        if !self.eat(b',') {
                            return Err(self.error("expected , or }"));
                        }
                    }
                }
                Ok(Value::Object(fields))
            }
            Some(b'-' | b'0'..=b'9') => {
                while self
                    .text
                    .get(self.at)
                    .is_some_and(|b| b.is_ascii_digit() || b"+-.eE".contains(b))
                {
                    self.at += 1;
                }
                Ok(Value::Number)
            }
            Some(_) => Err(self.error("unexpected text")),
        }
    }

    fn string(&mut self) -> Result<String, String> {
        if self.text.get(self.at) != Some(&b'"') {
            return Err(self.error("expected a string"));
        }
        self.at += 1;
        let mut out: Vec<u16> = Vec::new();
        let mut plain = Vec::new();
        let flush = |plain: &mut Vec<u8>, out: &mut Vec<u16>| {
            out.extend(String::from_utf8_lossy(plain).encode_utf16());
            plain.clear();
        };
        loop {
            let Some(&byte) = self.text.get(self.at) else {
                return Err(self.error("unterminated string"));
            };
            self.at += 1;
            match byte {
                b'"' => break,
                b'\\' => {
                    flush(&mut plain, &mut out);
                    let Some(&escape) = self.text.get(self.at) else {
                        return Err(self.error("unterminated string"));
                    };
                    self.at += 1;
                    match escape {
                        b'"' | b'\\' | b'/' => out.push(escape.into()),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'n' => out.push(10),
                        b'r' => out.push(13),
                        b't' => out.push(9),
                        b'u' => {
                            let hex = self
                                .text
                                .get(self.at..self.at + 4)
                                .and_then(|hex| std::str::from_utf8(hex).ok())
                                .and_then(|hex| u16::from_str_radix(hex, 16).ok())
                                .ok_or_else(|| self.error("bad \\u escape"))?;
                            self.at += 4;
                            out.push(hex);
                        }
                        _ => return Err(self.error("bad escape")),
                    }
                }
                _ => plain.push(byte),
            }
        }
        flush(&mut plain, &mut out);
        Ok(String::from_utf16_lossy(&out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_enabled_mods_in_file_order() {
        let json = "\u{feff}[\n {\"enabled\": true, \"folder\": \"Big Tanks\", \"id\": 3},\n \
            {\"folder\": \"off\", \"enabled\": false},\n {\"enabled\": true, \"folder\": \"a\\\"b\\u00e9\"},\n \
            {\"enabled\": true}, {\"enabled\": true, \"folder\": \"\"}, 7, null\n]";
        assert_eq!(enabled(json).unwrap(), ["Big Tanks", "a\"bé"]);
        assert_eq!(enabled("[]").unwrap(), Vec::<String>::new());
    }

    #[test]
    fn refuses_what_is_not_a_mod_list() {
        for json in ["", "{}", "[", "[{\"enabled\": true,}]", "[] x", "[\"\\q\"]"] {
            assert!(enabled(json).is_err(), "{json:?}");
        }
    }

    #[test]
    fn patch_names_lowercase_the_folder() {
        assert_eq!(
            patch_name(b"scripts/species/cars", "Big_Tanks").unwrap(),
            b"scripts/species/cars.big_tanks.patch"
        );
        assert_eq!(patch_name(b"t", "a\u{e9}"), None);
        assert_eq!(patch_name(b"t", "a/b"), None);
    }

    #[test]
    fn documents_resolves() {
        assert!(mods_json().is_some_and(|path| path.ends_with("mods.json")));
    }
}
