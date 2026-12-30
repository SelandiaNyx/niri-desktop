//! Validate the tiny, unfragmented MP4 produced by the encoder probe only.
//! This is a structural check of the fast-start index and two sample lengths.
//! It does not decode video or accept externally supplied recordings.

/// Consume one ordinary 32-bit MP4 atom. Indefinite and extended sizes
/// cannot occur in the probe's small, finalized, seekable output.
fn atom<'a>(data: &mut &'a [u8]) -> Option<(&'a [u8], &'a [u8])> {
    let size = u32::from_be_bytes(data.get(..4)?.try_into().ok()?) as usize;
    let payload = data.get(8..size)?;
    let kind = data.get(4..8)?;
    *data = data.get(size..)?;
    Some((kind, payload))
}

fn one<'a>(mut bytes: &'a [u8], name: &[u8; 4]) -> Option<&'a [u8]> {
    let mut found = None;
    while !bytes.is_empty() {
        let (tag, body) = atom(&mut bytes)?;
        if tag == name && found.replace(body).is_some() {
            return None;
        }
    }
    found
}

pub(super) fn two_frames(bytes: &[u8]) -> bool {
    check(bytes).is_some()
}

fn check(mut bytes: &[u8]) -> Option<()> {
    let (kind, brands) = atom(&mut bytes)?;
    if kind != b"ftyp" || brands.len() < 8 {
        return None;
    }
    let (mut movie, mut data) = (None, None);
    while !bytes.is_empty() {
        match atom(&mut bytes)? {
            (b"moov", body) if movie.is_none() && data.is_none() => movie = Some(body),
            (b"mdat", body) if movie.is_some() && data.is_none() => data = Some(body),
            (b"moov" | b"mdat" | b"ftyp", _) => return None,
            _ => {}
        }
    }
    let mut table = movie?;
    for tag in [b"trak", b"mdia", b"minf", b"stbl"] {
        table = one(table, tag)?;
    }
    let desc = one(table, b"stsd")?;
    if desc.get(..8)? != [0, 0, 0, 0, 0, 0, 0, 1] {
        return None;
    }
    let video = one(desc.get(8..)?, b"avc1")?;
    if video.get(24..28)? != [0, 64, 0, 64] {
        return None;
    }
    let sizes = one(table, b"stsz")?;
    let word = |offset: usize| -> Option<u64> {
        Some(u32::from_be_bytes(sizes.get(offset..offset + 4)?.try_into().ok()?) as u64)
    };
    if word(8)? != 2 {
        return None;
    }
    // FFmpeg writes either one common size or a length per sample.
    let lengths = match word(4)? {
        0 if sizes.len() == 20 => [word(12)?, word(16)?],
        n if sizes.len() == 12 => [n, n],
        _ => return None,
    };
    (!lengths.contains(&0) && lengths[0] + lengths[1] == data?.len() as u64).then_some(())
}
