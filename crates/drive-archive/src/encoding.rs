//! The canonical field encoding of record bodies.
//!
//! A body is a sequence of fields. Each field is a 2-byte big-endian tag, a
//! 4-byte big-endian length and the value. Bit 15 of the tag is the critical
//! flag; bits 0 to 14 are the tag number. Tag numbers are strictly
//! ascending, so each body has exactly one encoding.
//!
//! Value forms:
//! - `u64`: exactly 8 bytes, big-endian.
//! - `i64`: exactly 8 bytes, big-endian two's complement.
//! - bytes and text: the raw bytes. Text is UTF-8.
//! - list: a 4-byte big-endian item count, then each item as a 4-byte
//!   big-endian length and the item bytes.
//! - nested: a body of fields.

use crate::error::{ArchiveError, Result};

/// The largest record that a reader accepts, in bytes.
pub const MAX_RECORD_BYTES: usize = 64 * 1024 * 1024;
/// The largest number of items in one list.
pub const MAX_LIST_ITEMS: usize = 1 << 20;
/// The deepest nesting of bodies.
pub const MAX_DEPTH: usize = 8;

const CRITICAL: u16 = 0x8000;

/// Builds one body. Fields must be added in ascending tag order.
#[derive(Default)]
pub struct Encoder {
    buf: Vec<u8>,
    last: Option<u16>,
}

impl Encoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a field with the critical flag set. Version 1 writers set the
    /// flag on every field that they write.
    pub fn field(&mut self, tag: u16, value: &[u8]) -> &mut Self {
        assert!(tag > 0 && tag < CRITICAL, "tag number out of range");
        if let Some(last) = self.last {
            assert!(tag > last, "tags must ascend: {tag} after {last}");
        }
        self.last = Some(tag);
        self.buf.extend_from_slice(&(tag | CRITICAL).to_be_bytes());
        self.buf
            .extend_from_slice(&(value.len() as u32).to_be_bytes());
        self.buf.extend_from_slice(value);
        self
    }

    /// Adds a field without the critical flag. Readers that do not know it
    /// ignore it.
    pub fn optional_field(&mut self, tag: u16, value: &[u8]) -> &mut Self {
        assert!(tag > 0 && tag < CRITICAL, "tag number out of range");
        if let Some(last) = self.last {
            assert!(tag > last, "tags must ascend: {tag} after {last}");
        }
        self.last = Some(tag);
        self.buf.extend_from_slice(&tag.to_be_bytes());
        self.buf
            .extend_from_slice(&(value.len() as u32).to_be_bytes());
        self.buf.extend_from_slice(value);
        self
    }

    pub fn u64(&mut self, tag: u16, value: u64) -> &mut Self {
        self.field(tag, &value.to_be_bytes())
    }

    pub fn i64(&mut self, tag: u16, value: i64) -> &mut Self {
        self.field(tag, &value.to_be_bytes())
    }

    pub fn bytes(&mut self, tag: u16, value: &[u8]) -> &mut Self {
        self.field(tag, value)
    }

    pub fn text(&mut self, tag: u16, value: &str) -> &mut Self {
        self.field(tag, value.as_bytes())
    }

    pub fn list<I, B>(&mut self, tag: u16, items: I) -> &mut Self
    where
        I: IntoIterator<Item = B>,
        B: AsRef<[u8]>,
    {
        let value = encode_list(items);
        self.field(tag, &value)
    }

    pub fn nested(&mut self, tag: u16, body: &Encoder) -> &mut Self {
        let value = body.buf.clone();
        self.field(tag, &value)
    }

    pub fn finish(&self) -> Vec<u8> {
        self.buf.clone()
    }
}

/// Encodes a list value.
pub fn encode_list<I, B>(items: I) -> Vec<u8>
where
    I: IntoIterator<Item = B>,
    B: AsRef<[u8]>,
{
    let items: Vec<B> = items.into_iter().collect();
    let mut value = Vec::new();
    value.extend_from_slice(&(items.len() as u32).to_be_bytes());
    for item in &items {
        let item = item.as_ref();
        value.extend_from_slice(&(item.len() as u32).to_be_bytes());
        value.extend_from_slice(item);
    }
    value
}

/// One decoded field.
#[derive(Clone, Copy, Debug)]
pub struct Field<'a> {
    pub tag: u16,
    pub critical: bool,
    pub value: &'a [u8],
}

/// The decoded fields of one body.
#[derive(Clone, Debug)]
pub struct Fields<'a> {
    fields: Vec<Field<'a>>,
    depth: usize,
    what: &'static str,
}

/// Decodes a body. `what` names the body in error messages.
pub fn decode<'a>(bytes: &'a [u8], what: &'static str) -> Result<Fields<'a>> {
    decode_at(bytes, 0, what)
}

fn decode_at<'a>(bytes: &'a [u8], depth: usize, what: &'static str) -> Result<Fields<'a>> {
    if depth > MAX_DEPTH {
        return Err(ArchiveError::malformed(format!(
            "{what}: nesting deeper than {MAX_DEPTH}"
        )));
    }
    if bytes.len() > MAX_RECORD_BYTES {
        return Err(ArchiveError::malformed(format!(
            "{what}: body larger than {MAX_RECORD_BYTES} bytes"
        )));
    }
    let mut fields = Vec::new();
    let mut rest = bytes;
    let mut last: Option<u16> = None;
    while !rest.is_empty() {
        if rest.len() < 6 {
            return Err(ArchiveError::malformed(format!(
                "{what}: truncated field header"
            )));
        }
        let raw = u16::from_be_bytes([rest[0], rest[1]]);
        let len = u32::from_be_bytes([rest[2], rest[3], rest[4], rest[5]]) as usize;
        rest = &rest[6..];
        if len > rest.len() {
            return Err(ArchiveError::malformed(format!(
                "{what}: field length {len} exceeds the remaining {} bytes",
                rest.len()
            )));
        }
        let tag = raw & !CRITICAL;
        if tag == 0 {
            return Err(ArchiveError::malformed(format!("{what}: tag number 0")));
        }
        if let Some(last) = last {
            if tag <= last {
                return Err(ArchiveError::malformed(format!(
                    "{what}: tag {tag} does not ascend after {last}"
                )));
            }
        }
        last = Some(tag);
        fields.push(Field {
            tag,
            critical: raw & CRITICAL != 0,
            value: &rest[..len],
        });
        rest = &rest[len..];
    }
    Ok(Fields {
        fields,
        depth,
        what,
    })
}

/// Decodes a list value into its items.
pub fn decode_list<'a>(value: &'a [u8], what: &str) -> Result<Vec<&'a [u8]>> {
    if value.len() < 4 {
        return Err(ArchiveError::malformed(format!("{what}: truncated list")));
    }
    let count = u32::from_be_bytes([value[0], value[1], value[2], value[3]]) as usize;
    if count > MAX_LIST_ITEMS {
        return Err(ArchiveError::malformed(format!(
            "{what}: list of {count} items exceeds {MAX_LIST_ITEMS}"
        )));
    }
    // Each item needs at least its 4-byte length, so the count is bounded
    // by the bytes before any allocation.
    if count > (value.len() - 4) / 4 {
        return Err(ArchiveError::malformed(format!(
            "{what}: list count {count} exceeds its bytes"
        )));
    }
    let mut items = Vec::with_capacity(count);
    let mut rest = &value[4..];
    for _ in 0..count {
        if rest.len() < 4 {
            return Err(ArchiveError::malformed(format!(
                "{what}: truncated list item"
            )));
        }
        let len = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
        rest = &rest[4..];
        if len > rest.len() {
            return Err(ArchiveError::malformed(format!(
                "{what}: list item length {len} exceeds its bytes"
            )));
        }
        items.push(&rest[..len]);
        rest = &rest[len..];
    }
    if !rest.is_empty() {
        return Err(ArchiveError::malformed(format!(
            "{what}: {} bytes after the last list item",
            rest.len()
        )));
    }
    Ok(items)
}

impl<'a> Fields<'a> {
    /// Fails when a critical field has a tag that is not in `known`. Unknown
    /// fields without the critical flag are ignored; they stay in the
    /// signed bytes.
    pub fn check_known(&self, known: &[u16]) -> Result<()> {
        for field in &self.fields {
            if !known.contains(&field.tag) && field.critical {
                return Err(ArchiveError::unsupported(format!(
                    "{}: unknown critical field {}; a newer reader is necessary",
                    self.what, field.tag
                )));
            }
        }
        Ok(())
    }

    pub fn get(&self, tag: u16) -> Option<&'a [u8]> {
        self.fields.iter().find(|f| f.tag == tag).map(|f| f.value)
    }

    pub fn has(&self, tag: u16) -> bool {
        self.get(tag).is_some()
    }

    pub fn require(&self, tag: u16) -> Result<&'a [u8]> {
        self.get(tag)
            .ok_or_else(|| ArchiveError::malformed(format!("{}: missing field {tag}", self.what)))
    }

    pub fn u64(&self, tag: u16) -> Result<u64> {
        let value = self.require(tag)?;
        to_u64(value).ok_or_else(|| {
            ArchiveError::malformed(format!("{}: field {tag} is not 8 bytes", self.what))
        })
    }

    pub fn opt_u64(&self, tag: u16) -> Result<Option<u64>> {
        match self.get(tag) {
            None => Ok(None),
            Some(_) => self.u64(tag).map(Some),
        }
    }

    pub fn i64(&self, tag: u16) -> Result<i64> {
        Ok(self.u64(tag)? as i64)
    }

    pub fn opt_i64(&self, tag: u16) -> Result<Option<i64>> {
        Ok(self.opt_u64(tag)?.map(|v| v as i64))
    }

    pub fn bytes(&self, tag: u16) -> Result<&'a [u8]> {
        self.require(tag)
    }

    pub fn text(&self, tag: u16) -> Result<&'a str> {
        let value = self.require(tag)?;
        std::str::from_utf8(value).map_err(|_| {
            ArchiveError::malformed(format!("{}: field {tag} is not UTF-8", self.what))
        })
    }

    pub fn opt_text(&self, tag: u16) -> Result<Option<&'a str>> {
        match self.get(tag) {
            None => Ok(None),
            Some(_) => self.text(tag).map(Some),
        }
    }

    pub fn id(&self, tag: u16) -> Result<crate::Id> {
        crate::Id::from_slice(self.require(tag)?)
            .map_err(|e| e.context(format!("{} field {tag}", self.what)))
    }

    pub fn opt_id(&self, tag: u16) -> Result<Option<crate::Id>> {
        match self.get(tag) {
            None => Ok(None),
            Some(_) => self.id(tag).map(Some),
        }
    }

    pub fn digest(&self, tag: u16) -> Result<crate::Digest> {
        crate::Digest::from_slice(self.require(tag)?)
            .map_err(|e| e.context(format!("{} field {tag}", self.what)))
    }

    pub fn opt_digest(&self, tag: u16) -> Result<Option<crate::Digest>> {
        match self.get(tag) {
            None => Ok(None),
            Some(_) => self.digest(tag).map(Some),
        }
    }

    pub fn key32(&self, tag: u16) -> Result<[u8; 32]> {
        let value = self.require(tag)?;
        value.try_into().map_err(|_| {
            ArchiveError::malformed(format!("{}: field {tag} is not 32 bytes", self.what))
        })
    }

    pub fn list(&self, tag: u16) -> Result<Vec<&'a [u8]>> {
        decode_list(self.require(tag)?, self.what)
    }

    pub fn opt_list(&self, tag: u16) -> Result<Vec<&'a [u8]>> {
        match self.get(tag) {
            None => Ok(Vec::new()),
            Some(value) => decode_list(value, self.what),
        }
    }

    /// Decodes a nested body from a field value or a list item.
    pub fn nested(&self, value: &'a [u8], what: &'static str) -> Result<Fields<'a>> {
        decode_at(value, self.depth + 1, what)
    }

    pub fn nested_field(&self, tag: u16, what: &'static str) -> Result<Fields<'a>> {
        let value = self.require(tag)?;
        self.nested(value, what)
    }
}

fn to_u64(value: &[u8]) -> Option<u64> {
    let array: [u8; 8] = value.try_into().ok()?;
    Some(u64::from_be_bytes(array))
}

/// Decodes a list of 16-byte identifiers.
pub fn ids(items: &[&[u8]]) -> Result<Vec<crate::Id>> {
    items
        .iter()
        .map(|item| crate::Id::from_slice(item))
        .collect()
}

/// Decodes a list of 32-byte digests.
pub fn digests(items: &[&[u8]]) -> Result<Vec<crate::Digest>> {
    items
        .iter()
        .map(|item| crate::Digest::from_slice(item))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let mut inner = Encoder::new();
        inner.u64(1, 7);
        let mut enc = Encoder::new();
        enc.u64(1, 42)
            .text(2, "hé")
            .list(3, [b"a".as_slice(), b"bc".as_slice()])
            .nested(4, &inner);
        let bytes = enc.finish();
        let fields = decode(&bytes, "test").unwrap();
        fields.check_known(&[1, 2, 3, 4]).unwrap();
        assert_eq!(fields.u64(1).unwrap(), 42);
        assert_eq!(fields.text(2).unwrap(), "hé");
        assert_eq!(
            fields.list(3).unwrap(),
            vec![b"a".as_slice(), b"bc".as_slice()]
        );
        let nested = fields.nested_field(4, "inner").unwrap();
        assert_eq!(nested.u64(1).unwrap(), 7);
    }

    #[test]
    fn known_answer() {
        let mut enc = Encoder::new();
        enc.u64(1, 1).text(2, "a");
        assert_eq!(
            hex::encode(enc.finish()),
            "800100000008000000000000000180020000000161"
        );
    }

    #[test]
    fn rejects_unordered_and_unknown_critical() {
        // Tag 2 before tag 1.
        let bytes = hex::decode("8002000000016180010000000161").unwrap();
        assert!(decode(&bytes, "t").is_err());
        let mut enc = Encoder::new();
        enc.u64(9, 1);
        let bytes = enc.finish();
        let fields = decode(&bytes, "t").unwrap();
        assert_eq!(
            fields.check_known(&[1]).unwrap_err().kind,
            crate::ErrorKind::Unsupported
        );
        let mut enc = Encoder::new();
        enc.optional_field(9, b"x");
        let bytes = enc.finish();
        decode(&bytes, "t").unwrap().check_known(&[1]).unwrap();
    }

    #[test]
    fn rejects_list_bombs() {
        let value = [0xff, 0xff, 0xff, 0xff];
        assert!(decode_list(&value, "t").is_err());
    }
}
