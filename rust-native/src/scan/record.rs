use super::{timestamp, Result, INDEX_MASK};

pub(super) fn u16_at(data: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(data[offset..offset + 2].try_into().unwrap())
}

pub(super) fn u32_at(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap())
}

pub(super) fn u64_at(data: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(data[offset..offset + 8].try_into().unwrap())
}

pub(super) const DATA_COMPRESSED: u16 = 1;
pub(super) const DATA_SPARSE: u16 = 0x8000;
const DATA_ENCRYPTED: u16 = 0x4000;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Name {
    pub parent: u64,
    pub namespace: u8,
    pub text: Vec<u16>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Record {
    pub sequence: u16,
    pub directory: bool,
    pub links: u16,
    pub base: u64,
    pub attributes: Option<u32>,
    pub modified: Option<i64>,
    pub names: Vec<Name>,
    pub has_list: bool,
    pub extensions: Option<Vec<u64>>,
    pub logical: Option<u64>,
    pub allocated: Option<u64>,
    pub resident: bool,
    pub data_flags: u16,
    pub reparse_tag: Option<u32>,
    pub runs: Vec<(u64, u64)>,
}

pub(super) fn decode(data: &mut [u8], protected: bool, mft_header: bool) -> Result<Record> {
    if data.len() < 512 || data.len() > 65536 || data.len() % 512 != 0 || &data[..4] != b"FILE" {
        return Err("Invalid FILE record segment".into());
    }
    let first = usize::from(u16_at(data, 20));
    let flags = u16_at(data, 22);
    let used = u32_at(data, 24) as usize;
    if first < 42
        || first % 8 != 0
        || first + 4 > used
        || used > data.len()
        || u32_at(data, 28) as usize != data.len()
        || flags & 1 == 0
    {
        return Err("Invalid in-use FILE record bounds".into());
    }
    if protected {
        fixup(data, first)?;
    }
    let mut record = Record {
        sequence: u16_at(data, 16),
        links: u16_at(data, 18),
        directory: flags & 2 != 0,
        base: u64_at(data, 32),
        ..Record::default()
    };
    if record.sequence == 0 || (record.base != 0 && (record.base >> 48 == 0 || mft_header)) {
        return Err("Invalid FILE record sequence or extension reference".into());
    }
    let mut data_unknown = false;
    let mut offset = first;
    while offset + 4 <= used {
        let kind = u32_at(data, offset);
        if kind == u32::MAX {
            if let Some(attributes) = record.attributes.as_mut() {
                if record.reparse_tag.is_some() {
                    *attributes |= 0x400;
                }
            }
            // Windows metadata supplies sizes that this record cannot describe by itself.
            if data_unknown {
                record.logical = None;
                record.allocated = None;
                record.resident = false;
                record.data_flags = 0;
            }
            return Ok(record);
        }
        if offset + 16 > used {
            return Err("Truncated attribute header".into());
        }
        let length = u32_at(data, offset + 4) as usize;
        let form = data[offset + 8];
        let named = data[offset + 9] != 0;
        let minimum = if form == 1 { 64 } else { 24 };
        if form > 1 || length < minimum || length % 8 != 0 || length > used - offset {
            return Err("Invalid attribute bounds or form".into());
        }
        let attribute = &data[offset..offset + length];
        match kind {
            0x10 => {
                if form != 0 || named || record.attributes.is_some() {
                    return Err("Unexpected STANDARD_INFORMATION attribute".into());
                }
                let value = resident(attribute, 36)?;
                record.modified = timestamp(u64_at(value, 8));
                record.attributes = Some(u32_at(value, 32));
            }
            0x20 => {
                if mft_header || record.has_list || record.base != 0 || named {
                    return Err("Unexpected ATTRIBUTE_LIST attribute".into());
                }
                record.has_list = true;
                if form == 0 {
                    record.extensions = Some(attribute_references(resident(attribute, 26)?)?);
                }
            }
            0x30 => {
                if form != 0 || named {
                    return Err("Unexpected FILE_NAME attribute form".into());
                }
                let value = resident(attribute, 66)?;
                let units = usize::from(value[64]);
                let namespace = value[65];
                if units == 0 || 66 + 2 * units > value.len() || namespace > 3 {
                    return Err("Invalid FILE_NAME name or namespace".into());
                }
                record.names.push(Name {
                    parent: u64_at(value, 0),
                    namespace,
                    text: value[66..66 + 2 * units]
                        .chunks_exact(2)
                        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                        .collect(),
                });
            }
            // Only the first part of a split DATA attribute describes the whole file.
            0x80 if !named
                && !((record.has_list || record.base != 0)
                    && form == 1
                    && u64_at(attribute, 16) != 0) =>
            {
                if let Err(why) = decode_data(&mut record, attribute, form, mft_header) {
                    if mft_header {
                        return Err(why);
                    }
                    data_unknown = true;
                }
            }
            0xc0 => {
                let tag = if form == 0 {
                    u32_at(resident(attribute, 8)?, 0)
                } else {
                    0
                };
                record.merge_reparse(tag);
            }
            _ => {}
        }
        offset += length;
    }
    Err("Missing FILE record attribute terminator".into())
}

impl Record {
    pub fn merge_reparse(&mut self, tag: u32) {
        self.reparse_tag = Some(match self.reparse_tag {
            Some(previous) if previous != tag => 0,
            _ => tag,
        });
    }
}

fn fixup(data: &mut [u8], first: usize) -> Result<()> {
    let offset = usize::from(u16_at(data, 4));
    let count = usize::from(u16_at(data, 6));
    if count != data.len() / 512 + 1
        || offset < 42
        || offset % 2 != 0
        || offset + 2 * count > first.min(510)
    {
        return Err("Invalid FILE update-sequence array".into());
    }
    let sequence = u16_at(data, offset);
    for sector in 1..count {
        let tail = sector * 512 - 2;
        if u16_at(data, tail) != sequence {
            return Err("FILE record update-sequence mismatch".into());
        }
        let replacement = u16_at(data, offset + 2 * sector).to_le_bytes();
        data[tail..tail + 2].copy_from_slice(&replacement);
    }
    Ok(())
}

fn resident(attribute: &[u8], minimum: usize) -> Result<&[u8]> {
    let len = u32_at(attribute, 16) as usize;
    let offset = usize::from(u16_at(attribute, 20));
    if offset < 24 || offset > attribute.len() || len < minimum || len > attribute.len() - offset {
        return Err("Invalid resident attribute bounds".into());
    }
    Ok(&attribute[offset..offset + len])
}

fn attribute_references(mut value: &[u8]) -> Result<Vec<u64>> {
    let mut references = Vec::new();
    while !value.is_empty() {
        if value.len() < 26 {
            return Err("Truncated attribute list entry".into());
        }
        let kind = u32_at(value, 0);
        let length = usize::from(u16_at(value, 4));
        let name_len = usize::from(value[6]);
        let name_offset = usize::from(value[7]);
        if kind == 0
            || kind == u32::MAX
            || length < 26
            || length > value.len()
            || length % 8 != 0
            || (name_len != 0 && (name_offset < 26 || name_offset + 2 * name_len > length))
        {
            return Err("Invalid attribute list entry bounds".into());
        }
        let reference = u64_at(value, 16);
        if reference >> 48 == 0 {
            return Err("Invalid attribute list sequence".into());
        }
        references.push(reference);
        value = &value[length..];
    }
    references.sort_unstable();
    references.dedup();
    Ok(references)
}

fn decode_data(record: &mut Record, data: &[u8], form: u8, mft_header: bool) -> Result<()> {
    let flags = u16_at(data, 12);
    if record.logical.is_some() || flags & !(DATA_COMPRESSED | DATA_SPARSE | DATA_ENCRYPTED) != 0 {
        return Err("Unsupported or duplicate unnamed DATA attribute".into());
    }
    if mft_header && flags != 0 {
        return Err("Unexpected MFT DATA flags".into());
    }
    // Encryption keeps the ordinary mapping header and does not change size accounting.
    let flags = flags & !DATA_ENCRYPTED;
    record.data_flags = flags;
    if form == 0 {
        record.logical = Some(resident(data, 0)?.len() as u64);
        record.resident = true;
        return Ok(());
    }
    let highest = u64_at(data, 24) as i64;
    let mapping = usize::from(u16_at(data, 32));
    let mut allocated = u64_at(data, 40);
    let logical = u64_at(data, 48);
    let initialized = u64_at(data, 56);
    if u64_at(data, 16) != 0
        || !(-1..INDEX_MASK as i64).contains(&highest)
        || !(64..data.len()).contains(&mapping)
        || initialized > logical
        || logical > i64::MAX as u64
        || allocated > i64::MAX as u64
    {
        return Err("Invalid or extended unnamed DATA mapping".into());
    }
    if highest == -1 {
        if mft_header || allocated != 0 || logical != 0 || data[mapping] != 0 {
            return Err("Invalid empty unnamed DATA mapping".into());
        }
    } else if flags != 0 {
        if mapping < 72 {
            return Err("Unsupported sparse or compressed DATA mapping".into());
        }
        allocated = u64_at(data, 64);
        if allocated > i64::MAX as u64 {
            return Err("Invalid compressed or sparse allocation".into());
        }
    } else if allocated < logical {
        return Err("Invalid uncompressed DATA allocation".into());
    }
    record.logical = Some(logical);
    record.allocated = Some(allocated);
    if mft_header {
        record.runs = decode_runs(&data[mapping..], highest as u64 + 1)?;
    }
    Ok(())
}

fn decode_runs(mut data: &[u8], expected: u64) -> Result<Vec<(u64, u64)>> {
    let mut runs = Vec::new();
    let mut cluster = 0i64;
    let mut coverage = 0u64;
    while let Some((&header, payload)) = data.split_first() {
        if header == 0 {
            if coverage == expected {
                return Ok(runs);
            }
            return Err("Invalid MFT mapping coverage".into());
        }
        let length = usize::from(header & 15);
        let delta = usize::from(header >> 4);
        if !(1..=8).contains(&length) || !(1..=8).contains(&delta) || length + delta > payload.len()
        {
            return Err("Invalid or sparse MFT mapping pair".into());
        }
        let mut length_bytes = [0; 8];
        length_bytes[..length].copy_from_slice(&payload[..length]);
        let count = u64::from_le_bytes(length_bytes);
        let sign = if payload[length + delta - 1] & 128 != 0 {
            255
        } else {
            0
        };
        let mut delta_bytes = [sign; 8];
        delta_bytes[..delta].copy_from_slice(&payload[length..length + delta]);
        cluster = cluster
            .checked_add(i64::from_le_bytes(delta_bytes))
            .filter(|value| *value >= 0)
            .ok_or("Invalid MFT mapping LCN")?;
        coverage = coverage
            .checked_add(count)
            .filter(|value| *value <= expected && count != 0)
            .ok_or("Invalid MFT mapping coverage")?;
        runs.push((cluster as u64, count));
        data = &payload[length + delta..];
    }
    Err("Missing MFT mapping terminator".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(target: &mut [u8], offset: usize, bytes: &[u8]) {
        target[offset..offset + bytes.len()].copy_from_slice(bytes);
    }

    #[test]
    fn protected_record_decodes_unicode_parent_sequence_and_reparse_tag() {
        let mut data = vec![0; 1024];
        let name: Vec<_> = "żółć-💾".encode_utf16().collect();
        let file_name_length = (24 + 66 + 2 * name.len() + 7) & !7;
        let name_offset = 56;
        let reparse = name_offset + file_name_length;
        write(&mut data, 0, b"FILE");
        write(&mut data, 4, &48u16.to_le_bytes());
        write(&mut data, 6, &3u16.to_le_bytes());
        write(&mut data, 16, &9u16.to_le_bytes());
        write(&mut data, 18, &1u16.to_le_bytes());
        write(&mut data, 20, &(name_offset as u16).to_le_bytes());
        write(&mut data, 22, &1u16.to_le_bytes());
        write(&mut data, 24, &((reparse + 36) as u32).to_le_bytes());
        write(&mut data, 28, &1024u32.to_le_bytes());
        write(&mut data, 48, &42u16.to_le_bytes());
        write(&mut data, 510, &42u16.to_le_bytes());
        write(&mut data, 1022, &42u16.to_le_bytes());
        let parent = (7u64 << 48) | 25;
        write(&mut data, name_offset, &0x30u32.to_le_bytes());
        write(
            &mut data,
            name_offset + 4,
            &(file_name_length as u32).to_le_bytes(),
        );
        write(
            &mut data,
            name_offset + 16,
            &((66 + 2 * name.len()) as u32).to_le_bytes(),
        );
        write(&mut data, name_offset + 20, &24u16.to_le_bytes());
        write(&mut data, name_offset + 24, &parent.to_le_bytes());
        data[name_offset + 24 + 64] = name.len() as u8;
        data[name_offset + 24 + 65] = 3;
        for (index, unit) in name.iter().enumerate() {
            write(
                &mut data,
                name_offset + 24 + 66 + 2 * index,
                &unit.to_le_bytes(),
            );
        }
        write(&mut data, reparse, &0xc0u32.to_le_bytes());
        write(&mut data, reparse + 4, &32u32.to_le_bytes());
        write(&mut data, reparse + 16, &8u32.to_le_bytes());
        write(&mut data, reparse + 20, &24u16.to_le_bytes());
        write(&mut data, reparse + 24, &0xa0000003u32.to_le_bytes());
        write(&mut data, reparse + 32, &u32::MAX.to_le_bytes());
        let mut torn = data.clone();
        torn[1022] = 0;
        assert!(decode(&mut torn, true, false)
            .unwrap_err()
            .contains("update-sequence mismatch"));
        let record = decode(&mut data, true, false).unwrap();
        assert_eq!(record.sequence, 9);
        assert_eq!(
            record.names,
            [Name {
                parent,
                namespace: 3,
                text: name
            }]
        );
        assert_eq!(record.reparse_tag, Some(0xa0000003));
    }

    fn data_record(flags: u16, highest: i64, sizes: [u64; 4], runs: &[u8]) -> Vec<u8> {
        let mut data = vec![0; 1024];
        let attribute = 56;
        let end = attribute + 80;
        write(&mut data, 0, b"FILE");
        write(&mut data, 16, &1u16.to_le_bytes());
        write(&mut data, 18, &1u16.to_le_bytes());
        write(&mut data, 20, &(attribute as u16).to_le_bytes());
        write(&mut data, 22, &1u16.to_le_bytes());
        write(&mut data, 24, &(end as u32 + 8).to_le_bytes());
        write(&mut data, 28, &1024u32.to_le_bytes());
        write(&mut data, attribute, &0x80u32.to_le_bytes());
        write(&mut data, attribute + 4, &80u32.to_le_bytes());
        data[attribute + 8] = 1;
        write(&mut data, attribute + 12, &flags.to_le_bytes());
        write(&mut data, attribute + 24, &highest.to_le_bytes());
        write(&mut data, attribute + 32, &72u16.to_le_bytes());
        for (index, size) in sizes.iter().enumerate() {
            write(&mut data, attribute + 40 + 8 * index, &size.to_le_bytes());
        }
        write(&mut data, attribute + 72, runs);
        write(&mut data, end, &u32::MAX.to_le_bytes());
        data
    }

    #[test]
    fn encrypted_data_keeps_its_sizes_without_unsupported_flags() {
        let runs = [0x11, 1, 10, 0];
        // The fourth value is only an allocation total for sparse or compressed data.
        let mut encrypted = data_record(DATA_ENCRYPTED, 0, [4096, 100, 100, 7], &runs);
        let record = decode(&mut encrypted, false, false).unwrap();
        assert_eq!((record.logical, record.allocated), (Some(100), Some(4096)));
        assert_eq!(record.data_flags, 0);

        let flags = DATA_ENCRYPTED | DATA_SPARSE;
        let mut sparse = data_record(flags, 0, [8192, 8000, 100, 4096], &runs);
        let record = decode(&mut sparse, false, false).unwrap();
        assert_eq!((record.logical, record.allocated), (Some(8000), Some(4096)));
        assert_eq!(record.data_flags, DATA_SPARSE);
    }

    #[test]
    fn empty_nonresident_sparse_and_compressed_data_is_valid() {
        for flags in [0, DATA_SPARSE, DATA_COMPRESSED] {
            let mut data = data_record(flags, -1, [0; 4], &[0]);
            let record = decode(&mut data, false, false).unwrap();
            assert_eq!((record.logical, record.allocated), (Some(0), Some(0)));
        }
    }

    #[test]
    fn split_data_takes_its_sizes_from_the_first_part_only() {
        let runs = [0x11, 1, 10, 0];
        let mut first = data_record(0, 0, [8192, 8000, 8000, 0], &runs);
        write(&mut first, 32, &((1u64 << 48) | 40).to_le_bytes());
        let mut next = first.clone();
        write(&mut next, 56 + 16, &1u64.to_le_bytes());
        write(&mut next, 56 + 24, &1u64.to_le_bytes());
        let mut detached = next.clone();
        write(&mut detached, 32, &0u64.to_le_bytes());

        let record = decode(&mut first, false, false).unwrap();
        assert_eq!((record.logical, record.allocated), (Some(8000), Some(8192)));
        for mut data in [next, detached] {
            let record = decode(&mut data, false, false).unwrap();
            assert_eq!((record.logical, record.allocated), (None, None));
        }
    }

    #[test]
    fn unsupported_data_leaves_sizes_unknown_but_still_rejects_the_mft_header() {
        for (flags, initialized) in [(0x2000, 100), (0, 101)] {
            let mut data = data_record(flags, 0, [4096, 100, initialized, 0], &[0x11, 1, 10, 0]);
            let record = decode(&mut data, false, false).unwrap();
            assert_eq!((record.logical, record.allocated), (None, None));
            assert_eq!((record.sequence, record.data_flags), (1, 0));
            assert!(decode(&mut data, false, true).is_err());
        }
    }

    #[test]
    fn runlist_requires_declared_coverage_and_supports_negative_relative_lcn() {
        let pairs = [0x11, 3, 10, 0x11, 4, 246, 0];
        assert_eq!(decode_runs(&pairs, 7).unwrap(), [(10, 3), (0, 4)]);
        assert!(decode_runs(&pairs, 8).is_err());
        assert!(decode_runs(&[0x01, 7, 0], 7).is_err());
    }
}
