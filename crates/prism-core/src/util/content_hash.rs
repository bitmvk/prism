use serde::Serialize;
use serde::ser;
use std::cell::Cell;
use std::hash::{Hash, Hasher};

type ContentHasher = twox_hash::XxHash64;

const CONTENT_HASH_SEED: u64 = 0;

pub trait ContentHash {
    fn content_hash(&self) -> u64;
}

impl<T: Serialize + ?Sized> ContentHash for T {
    fn content_hash(&self) -> u64 {
        let mut h = ContentHasher::with_seed(CONTENT_HASH_SEED);
        let _feeding = FeedingAContentHash::begin();
        self.serialize(Feed(&mut h))
            .expect("hashing a value never fails: every serializer method writes to the hasher");
        h.finish()
    }
}

pub fn content_hash_of_bytes(bytes: &[u8]) -> u64 {
    let mut h = ContentHasher::with_seed(CONTENT_HASH_SEED);
    h.write(bytes);
    h.finish()
}

const READ_AND_HASHED_TOGETHER_BYTES: usize = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HashAndLength {
    pub hash: u64,
    pub length: u64,
}

pub fn content_hash_and_length_of(mut from: impl std::io::Read) -> std::io::Result<HashAndLength> {
    let mut h = ContentHasher::with_seed(CONTENT_HASH_SEED);
    let mut length = 0;
    let mut buffer = vec![0; READ_AND_HASHED_TOGETHER_BYTES];
    loop {
        match from.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                h.write(&buffer[..n]);
                length += n as u64;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(HashAndLength {
        hash: h.finish(),
        length,
    })
}

thread_local! {
    static CONTENT_HASHES_BEING_FED: Cell<u32> = const { Cell::new(0) };
}

struct FeedingAContentHash;

impl FeedingAContentHash {
    fn begin() -> Self {
        CONTENT_HASHES_BEING_FED.with(|fed| fed.set(fed.get() + 1));
        Self
    }
}

impl Drop for FeedingAContentHash {
    fn drop(&mut self) {
        CONTENT_HASHES_BEING_FED.with(|fed| fed.set(fed.get() - 1));
    }
}

pub(crate) fn is_feeding_a_content_hash() -> bool {
    CONTENT_HASHES_BEING_FED.with(|fed| fed.get() > 0)
}

const MEMOIZED_SHARED_VARIANT: u32 = u32::MAX;

pub(crate) fn feed_memoized<S: ser::Serializer>(
    s: S,
    memoized_content_hash: u64,
) -> Result<S::Ok, S::Error> {
    s.serialize_newtype_variant(
        "Shared",
        MEMOIZED_SHARED_VARIANT,
        "memoized",
        &memoized_content_hash,
    )
}

#[derive(Debug)]
pub struct Unhashable;

impl std::fmt::Display for Unhashable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a value's Serialize impl reported an error while hashing")
    }
}

impl std::error::Error for Unhashable {}

impl ser::Error for Unhashable {
    fn custom<T: std::fmt::Display>(_: T) -> Self {
        Unhashable
    }
}

fn hash_f32(h: &mut impl Hasher, v: f32) {
    h.write_u32(v.to_bits());
}

#[derive(Clone, Copy)]
enum Tag {
    None,
    Some,
    Unit,
    UnitVariant,
    NewtypeVariant,
    Seq,
    Map,
    Struct,
    TupleVariant,
    StructVariant,
    SeqEnd,
}

struct Feed<'h>(&'h mut ContentHasher);

impl Feed<'_> {
    fn tag(&mut self, t: Tag) {
        self.0.write_u8(t as u8);
    }

    fn len(&mut self, len: Option<usize>) {
        match len {
            Some(n) => self.0.write_usize(n),
            None => self.0.write_usize(usize::MAX),
        }
    }
}

impl<'h> ser::Serializer for Feed<'h> {
    type Ok = ();
    type Error = Unhashable;
    type SerializeSeq = Self;
    type SerializeTuple = Self;
    type SerializeTupleStruct = Self;
    type SerializeTupleVariant = Self;
    type SerializeMap = Self;
    type SerializeStruct = Self;
    type SerializeStructVariant = Self;

    fn serialize_bool(self, v: bool) -> Result<(), Unhashable> {
        v.hash(self.0);
        Ok(())
    }
    fn serialize_i8(self, v: i8) -> Result<(), Unhashable> {
        v.hash(self.0);
        Ok(())
    }
    fn serialize_i16(self, v: i16) -> Result<(), Unhashable> {
        v.hash(self.0);
        Ok(())
    }
    fn serialize_i32(self, v: i32) -> Result<(), Unhashable> {
        v.hash(self.0);
        Ok(())
    }
    fn serialize_i64(self, v: i64) -> Result<(), Unhashable> {
        v.hash(self.0);
        Ok(())
    }
    fn serialize_u8(self, v: u8) -> Result<(), Unhashable> {
        v.hash(self.0);
        Ok(())
    }
    fn serialize_u16(self, v: u16) -> Result<(), Unhashable> {
        v.hash(self.0);
        Ok(())
    }
    fn serialize_u32(self, v: u32) -> Result<(), Unhashable> {
        v.hash(self.0);
        Ok(())
    }
    fn serialize_u64(self, v: u64) -> Result<(), Unhashable> {
        v.hash(self.0);
        Ok(())
    }
    fn serialize_f32(self, v: f32) -> Result<(), Unhashable> {
        hash_f32(self.0, v);
        Ok(())
    }
    fn serialize_f64(self, v: f64) -> Result<(), Unhashable> {
        self.0.write_u64(v.to_bits());
        Ok(())
    }
    fn serialize_char(self, v: char) -> Result<(), Unhashable> {
        v.hash(self.0);
        Ok(())
    }
    fn serialize_str(self, v: &str) -> Result<(), Unhashable> {
        v.hash(self.0);
        Ok(())
    }
    fn serialize_bytes(self, v: &[u8]) -> Result<(), Unhashable> {
        v.hash(self.0);
        Ok(())
    }
    fn serialize_none(mut self) -> Result<(), Unhashable> {
        self.tag(Tag::None);
        Ok(())
    }
    fn serialize_some<T: ?Sized + Serialize>(mut self, v: &T) -> Result<(), Unhashable> {
        self.tag(Tag::Some);
        v.serialize(self)
    }
    fn serialize_unit(mut self) -> Result<(), Unhashable> {
        self.tag(Tag::Unit);
        Ok(())
    }
    fn serialize_unit_struct(mut self, _: &'static str) -> Result<(), Unhashable> {
        self.tag(Tag::Unit);
        Ok(())
    }
    fn serialize_unit_variant(
        mut self,
        _: &'static str,
        index: u32,
        _: &'static str,
    ) -> Result<(), Unhashable> {
        self.tag(Tag::UnitVariant);
        self.0.write_u32(index);
        Ok(())
    }
    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _: &'static str,
        v: &T,
    ) -> Result<(), Unhashable> {
        v.serialize(self)
    }
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        mut self,
        _: &'static str,
        index: u32,
        _: &'static str,
        v: &T,
    ) -> Result<(), Unhashable> {
        self.tag(Tag::NewtypeVariant);
        self.0.write_u32(index);
        v.serialize(self)
    }
    fn serialize_seq(mut self, len: Option<usize>) -> Result<Self, Unhashable> {
        self.tag(Tag::Seq);
        self.len(len);
        Ok(self)
    }
    fn serialize_tuple(mut self, len: usize) -> Result<Self, Unhashable> {
        self.tag(Tag::Seq);
        self.len(Some(len));
        Ok(self)
    }
    fn serialize_tuple_struct(mut self, _: &'static str, len: usize) -> Result<Self, Unhashable> {
        self.tag(Tag::Seq);
        self.len(Some(len));
        Ok(self)
    }
    fn serialize_tuple_variant(
        mut self,
        _: &'static str,
        index: u32,
        _: &'static str,
        len: usize,
    ) -> Result<Self, Unhashable> {
        self.tag(Tag::TupleVariant);
        self.0.write_u32(index);
        self.len(Some(len));
        Ok(self)
    }
    fn serialize_map(mut self, len: Option<usize>) -> Result<Self, Unhashable> {
        self.tag(Tag::Map);
        self.len(len);
        Ok(self)
    }
    fn serialize_struct(mut self, _: &'static str, _: usize) -> Result<Self, Unhashable> {
        self.tag(Tag::Struct);
        Ok(self)
    }
    fn serialize_struct_variant(
        mut self,
        _: &'static str,
        index: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self, Unhashable> {
        self.tag(Tag::StructVariant);
        self.0.write_u32(index);
        Ok(self)
    }
}

impl Feed<'_> {
    fn element<T: ?Sized + Serialize>(&mut self, v: &T) -> Result<(), Unhashable> {
        v.serialize(Feed(self.0))
    }

    fn close(mut self) -> Result<(), Unhashable> {
        self.tag(Tag::SeqEnd);
        Ok(())
    }
}

impl ser::SerializeSeq for Feed<'_> {
    type Ok = ();
    type Error = Unhashable;
    fn serialize_element<T: ?Sized + Serialize>(&mut self, v: &T) -> Result<(), Unhashable> {
        self.element(v)
    }
    fn end(self) -> Result<(), Unhashable> {
        self.close()
    }
}

impl ser::SerializeTuple for Feed<'_> {
    type Ok = ();
    type Error = Unhashable;
    fn serialize_element<T: ?Sized + Serialize>(&mut self, v: &T) -> Result<(), Unhashable> {
        self.element(v)
    }
    fn end(self) -> Result<(), Unhashable> {
        self.close()
    }
}

impl ser::SerializeTupleStruct for Feed<'_> {
    type Ok = ();
    type Error = Unhashable;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, v: &T) -> Result<(), Unhashable> {
        self.element(v)
    }
    fn end(self) -> Result<(), Unhashable> {
        self.close()
    }
}

impl ser::SerializeTupleVariant for Feed<'_> {
    type Ok = ();
    type Error = Unhashable;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, v: &T) -> Result<(), Unhashable> {
        self.element(v)
    }
    fn end(self) -> Result<(), Unhashable> {
        self.close()
    }
}

impl ser::SerializeMap for Feed<'_> {
    type Ok = ();
    type Error = Unhashable;
    fn serialize_key<T: ?Sized + Serialize>(&mut self, k: &T) -> Result<(), Unhashable> {
        self.element(k)
    }
    fn serialize_value<T: ?Sized + Serialize>(&mut self, v: &T) -> Result<(), Unhashable> {
        self.element(v)
    }
    fn end(self) -> Result<(), Unhashable> {
        self.close()
    }
}

impl ser::SerializeStruct for Feed<'_> {
    type Ok = ();
    type Error = Unhashable;
    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        name: &'static str,
        v: &T,
    ) -> Result<(), Unhashable> {
        name.hash(self.0);
        self.element(v)
    }
    fn skip_field(&mut self, name: &'static str) -> Result<(), Unhashable> {
        name.hash(self.0);
        self.tag(Tag::None);
        Ok(())
    }
    fn end(self) -> Result<(), Unhashable> {
        self.close()
    }
}

impl ser::SerializeStructVariant for Feed<'_> {
    type Ok = ();
    type Error = Unhashable;
    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        name: &'static str,
        v: &T,
    ) -> Result<(), Unhashable> {
        name.hash(self.0);
        self.element(v)
    }
    fn end(self) -> Result<(), Unhashable> {
        self.close()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_hash_to_the_published_xxh64_that_saved_photo_ids_hold() {
        assert_eq!(content_hash_of_bytes(b""), 0xef46_db37_51d8_e999);
        assert_eq!(content_hash_of_bytes(b"abc"), 0x44bc_2cf5_ad77_0999);
    }

    #[test]
    fn bytes_read_in_pieces_hash_as_they_do_at_once() {
        let bytes: Vec<u8> = (0..READ_AND_HASHED_TOGETHER_BYTES + 7)
            .map(|i| i as u8)
            .collect();
        for bytes in [&bytes[..], b"abc", b""] {
            assert_eq!(
                content_hash_and_length_of(bytes).unwrap(),
                HashAndLength {
                    hash: content_hash_of_bytes(bytes),
                    length: bytes.len() as u64
                }
            );
        }
    }

    #[test]
    fn floats_hash_by_bit_pattern() {
        assert_ne!(0.0f32.content_hash(), (-0.0f32).content_hash());
        assert_eq!(f32::NAN.content_hash(), f32::NAN.content_hash());
    }

    #[test]
    fn structure_is_part_of_the_hash() {
        let split = (vec!["ab".to_string()], vec!["c".to_string()]);
        let moved = (vec!["a".to_string()], vec!["bc".to_string()]);
        assert_ne!(split.content_hash(), moved.content_hash());
        assert_ne!(Some(0u32).content_hash(), None::<u32>.content_hash());
        assert_ne!(
            (vec![1u8], vec![2u8]).content_hash(),
            (vec![1u8, 2], Vec::<u8>::new()).content_hash()
        );
    }
}
