//! Just enough DER (X.690) to read certificates. Every length is checked.

pub const BOOLEAN: u8 = 0x01;
pub const INTEGER: u8 = 0x02;
pub const BIT_STRING: u8 = 0x03;
pub const OCTET_STRING: u8 = 0x04;
pub const OID: u8 = 0x06;
pub const UTC_TIME: u8 = 0x17;
pub const GENERALIZED_TIME: u8 = 0x18;
pub const SEQUENCE: u8 = 0x30;

/// A cursor over a series of DER values.
#[derive(Clone, Copy)]
pub struct Der<'a>(pub &'a [u8]);

/// One value: its tag, its contents, and the whole encoding including the header.
pub struct Tlv<'a> {
    pub tag: u8,
    pub value: &'a [u8],
    pub raw: &'a [u8],
}

impl<'a> Der<'a> {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn peek(&self) -> Option<u8> {
        self.0.first().copied()
    }

    pub fn read(&mut self) -> Option<Tlv<'a>> {
        let d = self.0;
        let tag = *d.first()?;
        if tag & 0x1F == 0x1F {
            return None; // multi-byte tags never appear in certificates
        }
        let first = *d.get(1)?;
        let (len, header) = if first < 0x80 {
            (first as usize, 2)
        } else {
            let n = (first & 0x7F) as usize;
            if n == 0 || n > 3 {
                return None;
            }
            let mut len = 0usize;
            for &b in d.get(2..2 + n)? {
                len = len << 8 | b as usize;
            }
            // DER wants the shortest form.
            if len < 0x80 || d[2] == 0 {
                return None;
            }
            (len, 2 + n)
        };
        let end = header.checked_add(len)?;
        let raw = d.get(..end)?;
        self.0 = &d[end..];
        Some(Tlv { tag, value: &raw[header..], raw })
    }

    /// The next value, which must have this tag.
    pub fn expect(&mut self, tag: u8) -> Option<Tlv<'a>> {
        let t = self.read()?;
        (t.tag == tag).then_some(t)
    }

    /// Descends into the next value.
    pub fn open(&mut self, tag: u8) -> Option<Der<'a>> {
        Some(Der(self.expect(tag)?.value))
    }

    /// The next value only if it has this tag.
    pub fn optional(&mut self, tag: u8) -> Option<Option<Tlv<'a>>> {
        if self.peek() == Some(tag) { self.read().map(Some) } else { Some(None) }
    }
}
