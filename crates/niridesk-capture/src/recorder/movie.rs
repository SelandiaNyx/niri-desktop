//! Check the finalized, seekable MP4 written by this recording attempt.
//! Inspect a bounded number of headers through the original descriptor,
//! including 64-bit box sizes for long recordings. Never map the media data,
//! decode a recording or follow a public path supplied by an encoder.

use std::fs::File;
use std::io::{self, ErrorKind};
use std::os::unix::fs::FileExt;

#[cfg(test)]
mod tests;

const MAX_BOXES: usize = 1024;

fn invalid() -> io::Error {
    io::Error::new(
        ErrorKind::InvalidData,
        "recording has no complete matching MP4 video track",
    )
}

#[derive(Clone, Copy)]
struct Atom {
    tag: [u8; 4],
    start: u64,
    end: u64,
}

impl Atom {
    fn read<const N: usize>(&self, file: &File, offset: u64) -> io::Result<[u8; N]> {
        if offset > (self.end - self.start).saturating_sub(N as u64)
            || N as u64 > self.end - self.start
        {
            return Err(invalid());
        }
        let mut bytes = [0; N];
        file.read_exact_at(&mut bytes, self.start + offset)?;
        Ok(bytes)
    }

    fn children(&self, file: &File) -> io::Result<Vec<Self>> {
        let mut cursor = *self;
        let mut atoms = Vec::new();
        while cursor.start < self.end {
            if atoms.len() >= MAX_BOXES {
                return Err(invalid());
            }
            let tag = cursor.read(file, 4)?;
            let (size, header) = match u32::from_be_bytes(cursor.read(file, 0)?) {
                1 => (u64::from_be_bytes(cursor.read(file, 8)?), 16),
                n => (u64::from(n), 8),
            };
            // A zero size would extend to EOF. The seekable fast-start muxer
            // must have filled in the final length before returning success.
            if size < header || size > self.end - cursor.start {
                return Err(invalid());
            }
            atoms.push(Self {
                tag,
                start: cursor.start + header,
                end: cursor.start + size,
            });
            cursor.start += size;
        }
        Ok(atoms)
    }
}

fn one(atoms: &[Atom], tag: &[u8; 4]) -> io::Result<Atom> {
    let mut iter = atoms.iter().filter(|atom| &atom.tag == tag);
    let atom = *iter.next().ok_or_else(invalid)?;
    if iter.next().is_some() {
        return Err(invalid());
    }
    Ok(atom)
}

pub(super) fn verify(file: &File, frames: u64, width: u32, height: u32) -> io::Result<u64> {
    let len = file.metadata()?.len();
    let top = Atom {
        tag: *b"root",
        start: 0,
        end: len,
    }
    .children(file)?;
    let brand = one(&top, b"ftyp")?;
    let index = one(&top, b"moov")?;
    let data = one(&top, b"mdat")?;
    if brand.start > 16
        || brand.end - brand.start < 8
        || brand.end > index.start
        || index.end > data.start
        || frames == 0
        || data.end - data.start < frames
    {
        return Err(invalid());
    }
    let movie = index.children(file)?;
    let mut video = false;
    for track in movie.iter().filter(|atom| &atom.tag == b"trak") {
        let media = one(&track.children(file)?, b"mdia")?.children(file)?;
        if one(&media, b"hdlr")?.read::<4>(file, 8)? != *b"vide" {
            continue;
        }
        if video {
            return Err(invalid());
        }
        let info = one(&media, b"minf")?.children(file)?;
        let table = one(&info, b"stbl")?.children(file)?;
        let desc = one(&table, b"stsd")?;
        let sizes = one(&table, b"stsz")?;
        // FFmpeg's MP4 muxer emits a single visual sample entry for these
        // encoders. The filter rounds both dimensions down to even pixels.
        let codec = desc.read::<4>(file, 12)?;
        let w = u16::from_be_bytes(desc.read(file, 40)?);
        let h = u16::from_be_bytes(desc.read(file, 42)?);
        let common = u64::from(u32::from_be_bytes(sizes.read(file, 4)?));
        let count = u64::from(u32::from_be_bytes(sizes.read(file, 8)?));
        if !matches!(&codec, b"avc1" | b"av01" | b"hev1" | b"hvc1")
            || u32::from(w) != width & !1
            || u32::from(h) != height & !1
            || count != frames
            || sizes.end - sizes.start != if common == 0 { 12 + count * 4 } else { 12 }
            || common * count > data.end - data.start
        {
            return Err(invalid());
        }
        video = true;
    }
    if !video {
        return Err(invalid());
    }
    Ok(len)
}
