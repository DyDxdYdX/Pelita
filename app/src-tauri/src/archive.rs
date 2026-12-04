use crate::{describe, Outcome};
use std::io::{Read, Seek, SeekFrom};

pub fn bounded_directory(
    source: &mut (impl Read + Seek),
    max_entries: usize,
    max_directory: u32,
) -> Outcome<usize> {
    // Check the entry count before the ZIP reader allocates a central-directory index.
    let length = source.seek(SeekFrom::End(0)).map_err(describe)?;
    let window = length.min(22 + u64::from(u16::MAX));
    source
        .seek(SeekFrom::Start(length - window))
        .map_err(describe)?;
    let mut tail = vec![0; window as usize];
    source.read_exact(&mut tail).map_err(describe)?;
    let last = tail.len().saturating_sub(22);
    for start in (0..=last).rev() {
        let footer = &tail[start..];
        if footer.len() < 22 || !footer.starts_with(b"PK\x05\x06") {
            continue;
        }
        let field = |offset| u16::from_le_bytes([footer[offset], footer[offset + 1]]);
        if footer.len() != 22 + usize::from(field(20)) {
            continue;
        }
        let count = usize::from(field(10));
        if field(4) != 0
            || field(6) != 0
            || field(8) != field(10)
            || !(1..=max_entries).contains(&count)
        {
            return Err("Too many archive entries or unsupported ZIP directory.".into());
        }
        let size = u32::from_le_bytes(footer[12..16].try_into().unwrap());
        let offset = u32::from_le_bytes(footer[16..20].try_into().unwrap());
        if size > max_directory
            || u64::from(size) + u64::from(offset) != length - window + start as u64
        {
            return Err("Invalid archive directory bounds.".into());
        }
        return Ok(count);
    }
    Err("Missing archive directory.".into())
}
