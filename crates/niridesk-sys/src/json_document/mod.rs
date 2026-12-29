//! Lossless, bounded JSON document operations for user-maintained configuration.
//! This layer locates elements and publishes byte-preserving edits. Individual
//! domains still decide which fields may be changed and how to validate them.
//! Errors never embed raw strings (the document can contain keys or free text).

mod array;
mod object;
mod transaction;

pub(crate) use array::Array;
pub(crate) use object::Object;
pub(crate) use transaction::{Change, update};

use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Error {
    Malformed,
    TooLarge,
}

impl From<serde_json::Error> for Error {
    fn from(_: serde_json::Error) -> Self {
        Self::Malformed
    }
}

impl From<Error> for std::io::Error {
    fn from(_: Error) -> Self {
        std::io::ErrorKind::InvalidData.into()
    }
}

fn skip_space(bytes: &[u8], i: &mut usize) {
    while matches!(bytes.get(*i), Some(b' ' | b'\r' | b'\n' | b'\t')) {
        *i += 1;
    }
}

fn consume<'a, T: Deserialize<'a>>(text: &'a str, pos: &mut usize) -> Result<T, Error> {
    let tail = text.get(*pos..).ok_or(Error::Malformed)?;
    let mut iter = serde_json::Deserializer::from_str(tail).into_iter::<T>();
    let value = iter.next().ok_or(Error::Malformed)??;
    *pos += iter.byte_offset();
    Ok(value)
}
