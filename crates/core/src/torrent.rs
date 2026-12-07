//! Reads the file list of a `.torrent` so the add dialog can offer a choice
//! before anything is handed to aria2.

use anyhow::{Context, Result, bail};
use rust_i18n::t;

/// One file inside a torrent.
#[derive(Debug, Clone, PartialEq)]
pub struct TorrentFile {
    /// aria2's `select-file` index (1-based, in torrent order).
    pub index: u64,
    /// Path inside the torrent, `/`-separated, without the torrent's name.
    pub path: String,
    pub length: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TorrentInfo {
    pub name: String,
    pub files: Vec<TorrentFile>,
}

impl TorrentInfo {
    pub fn total(&self) -> u64 {
        self.files.iter().map(|f| f.length).sum()
    }
}

/// A decoded bencode value; byte strings stay raw.
enum Value<'a> {
    Int(i64),
    Bytes(&'a [u8]),
    List(Vec<Value<'a>>),
    Dict(Vec<(&'a [u8], Value<'a>)>),
}

impl<'a> Value<'a> {
    fn get(&self, key: &str) -> Option<&Value<'a>> {
        match self {
            Value::Dict(items) => items.iter().find(|(k, _)| *k == key.as_bytes()).map(|(_, v)| v),
            _ => None,
        }
    }

    fn str(&self) -> Option<String> {
        match self {
            Value::Bytes(b) => Some(String::from_utf8_lossy(b).into_owned()),
            _ => None,
        }
    }

    fn int(&self) -> Option<i64> {
        match self {
            Value::Int(i) => Some(*i),
            _ => None,
        }
    }
}

struct Parser<'a> {
    data: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Result<u8> {
        self.data.get(self.pos).copied().with_context(|| t!("core.torrent.truncated"))
    }

    fn until(&mut self, end: u8) -> Result<&'a str> {
        let start = self.pos;
        let len = self.data[start..].iter().position(|b| *b == end).with_context(|| t!("core.torrent.truncated"))?;
        self.pos = start + len + 1;
        std::str::from_utf8(&self.data[start..start + len]).with_context(|| t!("core.torrent.invalid"))
    }

    fn value(&mut self) -> Result<Value<'a>> {
        self.depth += 1;
        if self.depth > 64 {
            bail!("{}", t!("core.torrent.invalid"));
        }
        let v = match self.peek()? {
            b'i' => {
                self.pos += 1;
                Value::Int(self.until(b'e')?.parse().with_context(|| t!("core.torrent.invalid"))?)
            }
            b'l' => {
                self.pos += 1;
                let mut items = vec![];
                while self.peek()? != b'e' {
                    items.push(self.value()?);
                }
                self.pos += 1;
                Value::List(items)
            }
            b'd' => {
                self.pos += 1;
                let mut items = vec![];
                while self.peek()? != b'e' {
                    let Value::Bytes(k) = self.value()? else { bail!("{}", t!("core.torrent.invalid")) };
                    items.push((k, self.value()?));
                }
                self.pos += 1;
                Value::Dict(items)
            }
            b'0'..=b'9' => {
                let len: usize = self.until(b':')?.parse().with_context(|| t!("core.torrent.invalid"))?;
                let end = self.pos.checked_add(len).filter(|e| *e <= self.data.len()).with_context(|| t!("core.torrent.truncated"))?;
                let b = &self.data[self.pos..end];
                self.pos = end;
                Value::Bytes(b)
            }
            _ => bail!("{}", t!("core.torrent.not_torrent")),
        };
        self.depth -= 1;
        Ok(v)
    }
}

/// Parses a `.torrent` file's name and file list.
pub fn parse(data: &[u8]) -> Result<TorrentInfo> {
    let root = Parser { data, pos: 0, depth: 0 }.value()?;
    let info = root.get("info").with_context(|| t!("core.torrent.not_torrent"))?;
    let name = info.get("name.utf-8").or(info.get("name")).and_then(Value::str).unwrap_or_default();
    let files = match info.get("files") {
        Some(Value::List(items)) => items
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let parts = match f.get("path.utf-8").or(f.get("path")) {
                    Some(Value::List(p)) => p.iter().filter_map(Value::str).collect::<Vec<_>>(),
                    _ => vec![],
                };
                TorrentFile {
                    index: i as u64 + 1,
                    path: parts.join("/"),
                    length: f.get("length").and_then(Value::int).unwrap_or(0).max(0) as u64,
                }
            })
            .collect(),
        _ => vec![TorrentFile {
            index: 1,
            path: name.clone(),
            length: info.get("length").and_then(Value::int).unwrap_or(0).max(0) as u64,
        }],
    };
    Ok(TorrentInfo { name, files })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multi_file() {
        let t = b"d8:announce3:url4:infod5:filesld6:lengthi263e4:pathl9:movie.mp4eed6:lengthi12e4:pathl6:extras7:a b.txteee4:name5:Bunny12:piece lengthi16384e6:pieces0:ee";
        let info = parse(t).unwrap();
        assert_eq!(info.name, "Bunny");
        assert_eq!(
            info.files,
            vec![
                TorrentFile { index: 1, path: "movie.mp4".into(), length: 263 },
                TorrentFile { index: 2, path: "extras/a b.txt".into(), length: 12 },
            ]
        );
        assert_eq!(info.total(), 275);
    }

    #[test]
    fn single_file() {
        let info = parse(b"d4:infod6:lengthi42e4:name7:one.isoee").unwrap();
        assert_eq!(info.files, vec![TorrentFile { index: 1, path: "one.iso".into(), length: 42 }]);
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse(b"<metalink/>").is_err());
        assert!(parse(b"d4:infod4:name").is_err());
        assert!(parse(b"d4:infod4:name999:xee").is_err());
        assert!(parse(b"de").is_err());
    }
}
