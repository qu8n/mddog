//! The MessagePack values that Neovim's RPC carries, and their encoding. Only what msgpack-rpc uses: no
//! timestamps, and extension values (Neovim's buffer, window and tab handles) keep their type and bytes.

use std::io::{self, Read};

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Nil,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Bin(Vec<u8>),
    Array(Vec<Value>),
    Map(Vec<(Value, Value)>),
    Ext(i8, Vec<u8>),
}

impl Value {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Int(n) => Some(*n),
            // Neovim's handles are extension values holding a msgpack integer.
            Value::Ext(_, b) => decode(&mut &b[..]).ok()?.as_i64(),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(a) => Some(a),
            _ => None,
        }
    }

    /// The value under a string key of a map.
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Map(m) => m.iter().find(|(k, _)| k.as_str() == Some(key)).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn map<K: Into<String>>(pairs: impl IntoIterator<Item = (K, Value)>) -> Value {
        Value::Map(pairs.into_iter().map(|(k, v)| (Value::Str(k.into()), v)).collect())
    }
}

impl From<&str> for Value {
    fn from(s: &str) -> Value {
        Value::Str(s.into())
    }
}

impl From<String> for Value {
    fn from(s: String) -> Value {
        Value::Str(s)
    }
}

impl From<i64> for Value {
    fn from(n: i64) -> Value {
        Value::Int(n)
    }
}

impl From<u32> for Value {
    fn from(n: u32) -> Value {
        Value::Int(i64::from(n))
    }
}

impl From<u16> for Value {
    fn from(n: u16) -> Value {
        Value::Int(i64::from(n))
    }
}

impl From<bool> for Value {
    fn from(b: bool) -> Value {
        Value::Bool(b)
    }
}

impl<T: Into<Value>> From<Vec<T>> for Value {
    fn from(v: Vec<T>) -> Value {
        Value::Array(v.into_iter().map(Into::into).collect())
    }
}

pub fn encode(v: &Value, out: &mut Vec<u8>) {
    match v {
        Value::Nil => out.push(0xc0),
        Value::Bool(b) => out.push(if *b { 0xc3 } else { 0xc2 }),
        Value::Int(n) => int(*n, out),
        Value::Float(f) => {
            out.push(0xcb);
            out.extend_from_slice(&f.to_be_bytes());
        }
        Value::Str(s) => {
            let n = s.len();
            if n < 32 {
                out.push(0xa0 | n as u8);
            } else {
                len(n, [0xd9, 0xda, 0xdb], out);
            }
            out.extend_from_slice(s.as_bytes());
        }
        Value::Bin(b) => {
            len(b.len(), [0xc4, 0xc5, 0xc6], out);
            out.extend_from_slice(b);
        }
        Value::Array(a) => {
            if a.len() < 16 {
                out.push(0x90 | a.len() as u8);
            } else {
                len(a.len(), [0, 0xdc, 0xdd], out);
            }
            for v in a {
                encode(v, out);
            }
        }
        Value::Map(m) => {
            if m.len() < 16 {
                out.push(0x80 | m.len() as u8);
            } else {
                len(m.len(), [0, 0xde, 0xdf], out);
            }
            for (k, v) in m {
                encode(k, out);
                encode(v, out);
            }
        }
        Value::Ext(t, b) => {
            match b.len() {
                1 => out.push(0xd4),
                2 => out.push(0xd5),
                4 => out.push(0xd6),
                8 => out.push(0xd7),
                16 => out.push(0xd8),
                n => len(n, [0xc7, 0xc8, 0xc9], out),
            }
            out.push(*t as u8);
            out.extend_from_slice(b);
        }
    }
}

fn int(n: i64, out: &mut Vec<u8>) {
    if (0..128).contains(&n) {
        out.push(n as u8);
    } else if (-32..0).contains(&n) {
        out.push(n as i8 as u8);
    } else if n >= 0 {
        out.push(0xcf);
        out.extend_from_slice(&(n as u64).to_be_bytes());
    } else {
        out.push(0xd3);
        out.extend_from_slice(&n.to_be_bytes());
    }
}

/// A length with the 8, 16 or 32 bit marker; a 0 marker means that width doesn't exist for the type.
fn len(n: usize, markers: [u8; 3], out: &mut Vec<u8>) {
    if n < 256 && markers[0] != 0 {
        out.extend([markers[0], n as u8]);
    } else if n < 65536 {
        out.push(markers[1]);
        out.extend_from_slice(&(n as u16).to_be_bytes());
    } else {
        out.push(markers[2]);
        out.extend_from_slice(&(n as u32).to_be_bytes());
    }
}

pub fn to_bytes(v: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    encode(v, &mut out);
    out
}

/// Reads one value. An end of input before it starts is `UnexpectedEof`.
pub fn decode(r: &mut impl Read) -> io::Result<Value> {
    let m = byte(r)?;
    Ok(match m {
        0x00..=0x7f => Value::Int(i64::from(m)),
        0x80..=0x8f => map(usize::from(m & 0x0f), r)?,
        0x90..=0x9f => array(usize::from(m & 0x0f), r)?,
        0xa0..=0xbf => string(usize::from(m & 0x1f), r)?,
        0xc0 => Value::Nil,
        0xc2 => Value::Bool(false),
        0xc3 => Value::Bool(true),
        0xc4 => Value::Bin(bytes(n(r, 1)?, r)?),
        0xc5 => Value::Bin(bytes(n(r, 2)?, r)?),
        0xc6 => Value::Bin(bytes(n(r, 4)?, r)?),
        0xc7 => ext(n(r, 1)?, r)?,
        0xc8 => ext(n(r, 2)?, r)?,
        0xc9 => ext(n(r, 4)?, r)?,
        0xca => Value::Float(f64::from(f32::from_bits(n(r, 4)? as u32))),
        0xcb => Value::Float(f64::from_bits(n(r, 8)? as u64)),
        0xcc => Value::Int(n(r, 1)? as i64),
        0xcd => Value::Int(n(r, 2)? as i64),
        0xce => Value::Int(n(r, 4)? as i64),
        0xcf => Value::Int(n(r, 8)? as u64 as i64),
        0xd0 => Value::Int(i64::from(n(r, 1)? as u8 as i8)),
        0xd1 => Value::Int(i64::from(n(r, 2)? as u16 as i16)),
        0xd2 => Value::Int(i64::from(n(r, 4)? as u32 as i32)),
        0xd3 => Value::Int(n(r, 8)? as u64 as i64),
        0xd4 => ext(1, r)?,
        0xd5 => ext(2, r)?,
        0xd6 => ext(4, r)?,
        0xd7 => ext(8, r)?,
        0xd8 => ext(16, r)?,
        0xd9 => string(n(r, 1)?, r)?,
        0xda => string(n(r, 2)?, r)?,
        0xdb => string(n(r, 4)?, r)?,
        0xdc => array(n(r, 2)?, r)?,
        0xdd => array(n(r, 4)?, r)?,
        0xde => map(n(r, 2)?, r)?,
        0xdf => map(n(r, 4)?, r)?,
        0xe0..=0xff => Value::Int(i64::from(m as i8)),
        0xc1 => return Err(io::Error::new(io::ErrorKind::InvalidData, "msgpack: 0xc1 is never used")),
    })
}

fn byte(r: &mut impl Read) -> io::Result<u8> {
    let mut b = [0u8; 1];
    r.read_exact(&mut b)?;
    Ok(b[0])
}

/// A big-endian unsigned number of `width` bytes.
fn n(r: &mut impl Read, width: usize) -> io::Result<usize> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b[8 - width..])?;
    Ok(u64::from_be_bytes(b) as usize)
}

fn bytes(len: usize, r: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut b = Vec::new();
    r.take(len as u64).read_to_end(&mut b)?;
    if b.len() < len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(b)
}

fn string(len: usize, r: &mut impl Read) -> io::Result<Value> {
    let b = bytes(len, r)?;
    // Neovim strings are bytes; a buffer line need not be UTF-8.
    Ok(String::from_utf8(b).map_or_else(|e| Value::Str(String::from_utf8_lossy(e.as_bytes()).into_owned()), Value::Str))
}

fn array(len: usize, r: &mut impl Read) -> io::Result<Value> {
    (0..len).map(|_| decode(r)).collect::<io::Result<_>>().map(Value::Array)
}

fn map(len: usize, r: &mut impl Read) -> io::Result<Value> {
    (0..len).map(|_| Ok((decode(r)?, decode(r)?))).collect::<io::Result<_>>().map(Value::Map)
}

fn ext(len: usize, r: &mut impl Read) -> io::Result<Value> {
    let t = byte(r)? as i8;
    Ok(Value::Ext(t, bytes(len, r)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round(v: Value) {
        let b = to_bytes(&v);
        assert_eq!(decode(&mut &b[..]).unwrap(), v, "{b:02x?}");
    }

    #[test]
    fn every_kind_reads_back() {
        for n in [0, 1, 127, 128, 255, 256, 65535, 65536, i64::MAX, -1, -32, -33, -128, -129, -40000, i64::MIN] {
            round(Value::Int(n));
        }
        for len in [0, 31, 32, 255, 256, 70000] {
            round(Value::Str("é".repeat(len / 2) + &"x".repeat(len % 2)));
            round(Value::Bin(vec![7; len]));
        }
        for len in [0, 15, 16, 70000] {
            round(Value::Array(vec![Value::Nil; len]));
        }
        round(Value::map((0..20).map(|i| (format!("k{i}"), Value::Bool(i % 2 == 0)))));
        round(Value::Float(-1.5));
        for len in [1, 2, 4, 8, 16, 3, 300] {
            round(Value::Ext(1, vec![9; len]));
        }
    }

    #[test]
    fn known_bytes_decode() {
        // A request [0, 1, "nvim_ui_send", ["hi"]].
        let b = [0x94, 0x00, 0x01, 0xac, b'n', b'v', b'i', b'm', b'_', b'u', b'i', b'_', b's', b'e', b'n', b'd', 0x91, 0xa2, b'h', b'i'];
        let v = decode(&mut &b[..]).unwrap();
        assert_eq!(v, Value::Array(vec![Value::Int(0), Value::Int(1), "nvim_ui_send".into(), Value::Array(vec!["hi".into()])]));
        assert_eq!(to_bytes(&v), b);
        // Window handles: ext type 1 holding the integer 5, and 1000.
        assert_eq!(decode(&mut &[0xd4, 0x01, 0x05][..]).unwrap().as_i64(), Some(5));
        assert_eq!(decode(&mut &[0xc7, 0x03, 0x01, 0xcd, 0x03, 0xe8][..]).unwrap().as_i64(), Some(1000));
        assert_eq!(decode(&mut &[0xca, 0x3f, 0xc0, 0, 0][..]).unwrap(), Value::Float(1.5));
    }

    #[test]
    fn a_cut_value_is_an_error() {
        let b = to_bytes(&Value::Str("hello".into()));
        assert_eq!(decode(&mut &b[..3]).unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
        assert_eq!(decode(&mut &[][..]).unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    }
}
