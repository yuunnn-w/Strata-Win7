//! Minimal GGUF v2/v3 metadata reader.
//!
//! Only the header and the metadata key/value block are read: the tokenizer lives there, and the
//! tensor data of a 20 GB model never needs to be touched.  Reference: the GGUF specification and
//! upstream `terminal/tools/gguf_reader.py`.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

pub const GGUF_MAGIC: u32 = 0x4655_4747; // "GGUF" little-endian

#[derive(Debug, thiserror::Error)]
pub enum GgufError {
    #[error("gguf io: {0}")]
    Io(#[from] std::io::Error),
    #[error("not a GGUF file (magic {0:#x})")]
    Magic(u32),
    #[error("unsupported GGUF version {0}")]
    Version(u32),
    #[error("gguf metadata is truncated or malformed at {0}")]
    Malformed(&'static str),
    #[error("gguf value of {0} has an unsupported type {1}")]
    Type(String, u32),
}

#[derive(Debug, Clone, PartialEq)]
pub enum MetaValue {
    U8(u8),
    I8(i8),
    U16(u16),
    I16(i16),
    U32(u32),
    I32(i32),
    F32(f32),
    Bool(bool),
    String(String),
    Array(Vec<MetaValue>),
    U64(u64),
    I64(i64),
    F64(f64),
}

impl MetaValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            MetaValue::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            MetaValue::U8(v) => Some(*v as u64),
            MetaValue::U16(v) => Some(*v as u64),
            MetaValue::U32(v) => Some(*v as u64),
            MetaValue::U64(v) => Some(*v),
            MetaValue::I8(v) if *v >= 0 => Some(*v as u64),
            MetaValue::I16(v) if *v >= 0 => Some(*v as u64),
            MetaValue::I32(v) if *v >= 0 => Some(*v as u64),
            MetaValue::I64(v) if *v >= 0 => Some(*v as u64),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            MetaValue::I8(v) => Some(*v as i64),
            MetaValue::I16(v) => Some(*v as i64),
            MetaValue::I32(v) => Some(*v as i64),
            MetaValue::I64(v) => Some(*v),
            MetaValue::U8(v) => Some(*v as i64),
            MetaValue::U16(v) => Some(*v as i64),
            MetaValue::U32(v) => Some(*v as i64),
            MetaValue::U64(v) => Some(*v as i64),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            MetaValue::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[MetaValue]> {
        match self {
            MetaValue::Array(v) => Some(v),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Gguf {
    pub version: u32,
    pub tensor_count: u64,
    pub metadata: BTreeMap<String, MetaValue>,
}

fn read_u32<R: Read>(r: &mut R) -> Result<u32, GgufError> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn read_u64<R: Read>(r: &mut R) -> Result<u64, GgufError> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}

fn read_string<R: Read>(r: &mut R) -> Result<String, GgufError> {
    let len = read_u64(r)? as usize;
    // A tokenizer vocabulary is the largest legitimate string (a few hundred bytes); a length that
    // cannot be a metadata string means a corrupt header, not a 4 GB allocation.
    if len > 1 << 28 {
        return Err(GgufError::Malformed("string length"));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn read_value<R: Read>(r: &mut R, ty: u32, depth: u32, key: &str) -> Result<MetaValue, GgufError> {
    if depth > 8 {
        return Err(GgufError::Malformed("array nesting"));
    }
    Ok(match ty {
        0 => {
            let mut b = [0u8; 1];
            r.read_exact(&mut b)?;
            MetaValue::U8(b[0])
        }
        1 => {
            let mut b = [0u8; 1];
            r.read_exact(&mut b)?;
            MetaValue::I8(b[0] as i8)
        }
        2 => {
            let mut b = [0u8; 2];
            r.read_exact(&mut b)?;
            MetaValue::U16(u16::from_le_bytes(b))
        }
        3 => {
            let mut b = [0u8; 2];
            r.read_exact(&mut b)?;
            MetaValue::I16(i16::from_le_bytes(b))
        }
        4 => MetaValue::U32(read_u32(r)?),
        5 => MetaValue::I32(read_u32(r)? as i32),
        6 => MetaValue::F32(f32::from_bits(read_u32(r)?)),
        7 => {
            let mut b = [0u8; 1];
            r.read_exact(&mut b)?;
            MetaValue::Bool(b[0] != 0)
        }
        8 => MetaValue::String(read_string(r)?),
        9 => {
            let elem = read_u32(r)?;
            let count = read_u64(r)?;
            // 248k tokens is the realistic maximum; refuse a count that would only come from corruption.
            if count > 64_000_000 {
                return Err(GgufError::Malformed("array length"));
            }
            let mut out = Vec::with_capacity(count.min(1 << 20) as usize);
            for _ in 0..count {
                out.push(read_value(r, elem, depth + 1, key)?);
            }
            MetaValue::Array(out)
        }
        10 => MetaValue::U64(read_u64(r)?),
        11 => MetaValue::I64(read_u64(r)? as i64),
        12 => MetaValue::F64(f64::from_bits(read_u64(r)?)),
        other => return Err(GgufError::Type(key.to_string(), other)),
    })
}

impl Gguf {
    /// Read the header and the metadata block.  `max_kv` bounds a corrupt file's memory use.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, GgufError> {
        let file = File::open(path)?;
        let mut r = BufReader::with_capacity(1 << 20, file);
        Self::read_from(&mut r)
    }

    pub fn read_from<R: Read + Seek>(r: &mut R) -> Result<Self, GgufError> {
        let magic = read_u32(r)?;
        if magic != GGUF_MAGIC {
            return Err(GgufError::Magic(magic));
        }
        let version = read_u32(r)?;
        if version != 2 && version != 3 {
            return Err(GgufError::Version(version));
        }
        let tensor_count = read_u64(r)?;
        let kv_count = read_u64(r)?;
        if kv_count > 1_000_000 {
            return Err(GgufError::Malformed("metadata count"));
        }
        let mut metadata = BTreeMap::new();
        for _ in 0..kv_count {
            let key = read_string(r)?;
            let ty = read_u32(r)?;
            let value = read_value(r, ty, 0, &key)?;
            metadata.insert(key, value);
        }
        // Leave the tensor-info block unread: the caller only wants the metadata.
        Ok(Self {
            version,
            tensor_count,
            metadata,
        })
    }

    /// Rewind and skip to the tensor info block (for callers that need it later).
    pub fn skip_to_tensor_info<R: Read + Seek>(&self, r: &mut R) -> Result<(), GgufError> {
        r.seek(SeekFrom::Start(0))?;
        let _ = read_u32(r)?;
        let _ = read_u32(r)?;
        let _ = read_u64(r)?;
        let kv_count = read_u64(r)?;
        for _ in 0..kv_count {
            let key = read_string(r)?;
            let ty = read_u32(r)?;
            let _ = read_value(r, ty, 0, &key)?;
        }
        Ok(())
    }

    pub fn get(&self, key: &str) -> Option<&MetaValue> {
        self.metadata.get(key)
    }

    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(MetaValue::as_str)
    }

    pub fn get_u64(&self, key: &str) -> Option<u64> {
        self.get(key).and_then(MetaValue::as_u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn push_string(out: &mut Vec<u8>, s: &str) {
        out.extend_from_slice(&(s.len() as u64).to_le_bytes());
        out.extend_from_slice(s.as_bytes());
    }

    #[test]
    fn reads_a_small_metadata_block() {
        let mut b = Vec::new();
        b.extend_from_slice(&GGUF_MAGIC.to_le_bytes());
        b.extend_from_slice(&3u32.to_le_bytes());
        b.extend_from_slice(&0u64.to_le_bytes()); // tensors
        b.extend_from_slice(&3u64.to_le_bytes()); // kv count
        push_string(&mut b, "general.architecture");
        b.extend_from_slice(&8u32.to_le_bytes());
        push_string(&mut b, "qwen4exp");
        push_string(&mut b, "tokenizer.ggml.add_bos_token");
        b.extend_from_slice(&7u32.to_le_bytes()); // bool
        b.push(0);
        push_string(&mut b, "tokenizer.ggml.tokens");
        b.extend_from_slice(&9u32.to_le_bytes()); // array
        b.extend_from_slice(&8u32.to_le_bytes()); // of string
        b.extend_from_slice(&2u64.to_le_bytes());
        push_string(&mut b, "hello");
        push_string(&mut b, "world");
        let g = Gguf::read_from(&mut Cursor::new(b)).unwrap();
        assert_eq!(g.version, 3);
        assert_eq!(g.get_str("general.architecture"), Some("qwen4exp"));
        assert_eq!(g.get("tokenizer.ggml.add_bos_token").and_then(MetaValue::as_bool), Some(false));
        let arr = g.get("tokenizer.ggml.tokens").and_then(MetaValue::as_array).unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[1].as_str(), Some("world"));
    }

    #[test]
    fn rejects_a_foreign_file() {
        let mut b = Vec::new();
        b.extend_from_slice(&0x1234_5678u32.to_le_bytes());
        assert!(matches!(
            Gguf::read_from(&mut Cursor::new(b)),
            Err(GgufError::Magic(_))
        ));
    }
}
