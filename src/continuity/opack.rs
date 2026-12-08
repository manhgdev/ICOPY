use anyhow::{anyhow, bail, ensure, Result};
use std::collections::BTreeMap;

/// Minimal Apple OPACK binary value codec used by Rapport (`_companion-link._tcp`) messages
/// for Handoff (`NSUserActivityTypeBrowsingWeb`) and Universal Clipboard (`UAPasteboard`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpackValue {
    Null,
    Bool(bool),
    Int(i64),
    String(String),
    Bytes(Vec<u8>),
    Array(Vec<OpackValue>),
    Dict(BTreeMap<String, OpackValue>),
}

impl OpackValue {
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        encode_value(self, &mut out)?;
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut cursor = 0;
        let value = decode_value(bytes, &mut cursor)?;
        ensure!(cursor == bytes.len(), "trailing bytes after OPACK value");
        Ok(value)
    }
}

fn encode_value(value: &OpackValue, out: &mut Vec<u8>) -> Result<()> {
    match value {
        OpackValue::Null => out.push(0x04),
        OpackValue::Bool(true) => out.push(0x01),
        OpackValue::Bool(false) => out.push(0x02),
        OpackValue::Int(v) => {
            if (0..=0x27).contains(v) {
                out.push(0x08 + (*v as u8));
            } else if *v >= 0 && *v <= u8::MAX as i64 {
                out.push(0x30);
                out.push(*v as u8);
            } else if *v >= 0 && *v <= u16::MAX as i64 {
                out.push(0x31);
                out.extend_from_slice(&(*v as u16).to_le_bytes());
            } else if *v >= 0 && *v <= u32::MAX as i64 {
                out.push(0x32);
                out.extend_from_slice(&(*v as u32).to_le_bytes());
            } else {
                out.push(0x33);
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        OpackValue::String(s) => {
            let bytes = s.as_bytes();
            if bytes.len() <= 0x20 {
                out.push(0x40 + bytes.len() as u8);
            } else if bytes.len() <= u8::MAX as usize {
                out.push(0x61);
                out.push(bytes.len() as u8);
            } else if bytes.len() <= u16::MAX as usize {
                out.push(0x62);
                out.extend_from_slice(&(bytes.len() as u16).to_le_bytes());
            } else {
                out.push(0x63);
                out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            }
            out.extend_from_slice(bytes);
        }
        OpackValue::Bytes(bytes) => {
            if bytes.len() <= 0x20 {
                out.push(0x70 + bytes.len() as u8);
            } else if bytes.len() <= u8::MAX as usize {
                out.push(0x91);
                out.push(bytes.len() as u8);
            } else if bytes.len() <= u16::MAX as usize {
                out.push(0x92);
                out.extend_from_slice(&(bytes.len() as u16).to_le_bytes());
            } else {
                out.push(0x93);
                out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            }
            out.extend_from_slice(bytes);
        }
        OpackValue::Array(items) => {
            if items.len() < 0x0F {
                out.push(0xD0 + items.len() as u8);
                for item in items {
                    encode_value(item, out)?;
                }
            } else {
                out.push(0xDF);
                for item in items {
                    encode_value(item, out)?;
                }
                out.push(0x03);
            }
        }
        OpackValue::Dict(map) => {
            if map.len() < 0x0F {
                out.push(0xE0 + map.len() as u8);
                for (k, v) in map {
                    encode_value(&OpackValue::String(k.clone()), out)?;
                    encode_value(v, out)?;
                }
            } else {
                out.push(0xEF);
                for (k, v) in map {
                    encode_value(&OpackValue::String(k.clone()), out)?;
                    encode_value(v, out)?;
                }
                out.push(0x03);
            }
        }
    }
    Ok(())
}

fn read_bytes<'a>(bytes: &'a [u8], cursor: &mut usize, len: usize) -> Result<&'a [u8]> {
    ensure!(*cursor + len <= bytes.len(), "unexpected end of OPACK data");
    let slice = &bytes[*cursor..*cursor + len];
    *cursor += len;
    Ok(slice)
}

fn decode_value(bytes: &[u8], cursor: &mut usize) -> Result<OpackValue> {
    let tag = read_bytes(bytes, cursor, 1)?[0];
    match tag {
        0x01 => Ok(OpackValue::Bool(true)),
        0x02 => Ok(OpackValue::Bool(false)),
        0x04 => Ok(OpackValue::Null),
        0x08..=0x2F => Ok(OpackValue::Int((tag - 0x08) as i64)),
        0x30 => Ok(OpackValue::Int(read_bytes(bytes, cursor, 1)?[0] as i64)),
        0x31 => {
            let b = read_bytes(bytes, cursor, 2)?;
            Ok(OpackValue::Int(u16::from_le_bytes([b[0], b[1]]) as i64))
        }
        0x32 => {
            let b = read_bytes(bytes, cursor, 4)?;
            Ok(OpackValue::Int(
                u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as i64,
            ))
        }
        0x33 => {
            let b = read_bytes(bytes, cursor, 8)?;
            Ok(OpackValue::Int(i64::from_le_bytes([
                b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
            ])))
        }
        0x40..=0x60 => {
            let len = (tag - 0x40) as usize;
            let raw = read_bytes(bytes, cursor, len)?;
            Ok(OpackValue::String(std::str::from_utf8(raw)?.to_string()))
        }
        0x61 => {
            let len = read_bytes(bytes, cursor, 1)?[0] as usize;
            let raw = read_bytes(bytes, cursor, len)?;
            Ok(OpackValue::String(std::str::from_utf8(raw)?.to_string()))
        }
        0x62 => {
            let b = read_bytes(bytes, cursor, 2)?;
            let len = u16::from_le_bytes([b[0], b[1]]) as usize;
            let raw = read_bytes(bytes, cursor, len)?;
            Ok(OpackValue::String(std::str::from_utf8(raw)?.to_string()))
        }
        0x63 => {
            let b = read_bytes(bytes, cursor, 4)?;
            let len = u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize;
            let raw = read_bytes(bytes, cursor, len)?;
            Ok(OpackValue::String(std::str::from_utf8(raw)?.to_string()))
        }
        0x70..=0x90 => {
            let len = (tag - 0x70) as usize;
            Ok(OpackValue::Bytes(read_bytes(bytes, cursor, len)?.to_vec()))
        }
        0x91 => {
            let len = read_bytes(bytes, cursor, 1)?[0] as usize;
            Ok(OpackValue::Bytes(read_bytes(bytes, cursor, len)?.to_vec()))
        }
        0x92 => {
            let b = read_bytes(bytes, cursor, 2)?;
            let len = u16::from_le_bytes([b[0], b[1]]) as usize;
            Ok(OpackValue::Bytes(read_bytes(bytes, cursor, len)?.to_vec()))
        }
        0x93 => {
            let b = read_bytes(bytes, cursor, 4)?;
            let len = u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize;
            Ok(OpackValue::Bytes(read_bytes(bytes, cursor, len)?.to_vec()))
        }
        0xD0..=0xDE => {
            let count = (tag - 0xD0) as usize;
            let mut items = Vec::with_capacity(count);
            for _ in 0..count {
                items.push(decode_value(bytes, cursor)?);
            }
            Ok(OpackValue::Array(items))
        }
        0xDF => {
            let mut items = Vec::new();
            while *cursor < bytes.len() && bytes[*cursor] != 0x03 {
                items.push(decode_value(bytes, cursor)?);
            }
            ensure!(
                *cursor < bytes.len() && bytes[*cursor] == 0x03,
                "unterminated OPACK array"
            );
            *cursor += 1;
            Ok(OpackValue::Array(items))
        }
        0xE0..=0xEE => {
            let count = (tag - 0xE0) as usize;
            let mut map = BTreeMap::new();
            for _ in 0..count {
                let OpackValue::String(key) = decode_value(bytes, cursor)? else {
                    return Err(anyhow!("OPACK dict key must be string"));
                };
                let value = decode_value(bytes, cursor)?;
                map.insert(key, value);
            }
            Ok(OpackValue::Dict(map))
        }
        0xEF => {
            let mut map = BTreeMap::new();
            while *cursor < bytes.len() && bytes[*cursor] != 0x03 {
                let OpackValue::String(key) = decode_value(bytes, cursor)? else {
                    return Err(anyhow!("OPACK dict key must be string"));
                };
                let value = decode_value(bytes, cursor)?;
                map.insert(key, value);
            }
            ensure!(
                *cursor < bytes.len() && bytes[*cursor] == 0x03,
                "unterminated OPACK dict"
            );
            *cursor += 1;
            Ok(OpackValue::Dict(map))
        }
        other => bail!("unsupported OPACK tag: 0x{other:02x}"),
    }
}
