//! Duplicate search that samples file content before it reads whole files.
use super::*;
use std::os::windows::fs::FileExt;

/// Bytes sampled at each end. A zero tail samples only the head.
#[derive(Clone, Copy)]
pub struct Sample {
    pub head: usize,
    pub tail: usize,
}

pub struct Found {
    pub groups: Vec<DuplicateGroup>,
    pub skipped: DuplicateSkips,
    pub changed: Vec<usize>,
}

struct Entry {
    id: usize,
    stamp: ContentStamp,
    key: Digest,
}

pub fn find(
    tree: &Tree,
    root: &Path,
    folder: usize,
    sample: Sample,
    cancelled: &AtomicBool,
) -> Result<Found> {
    let mut skipped = DuplicateSkips::default();
    // A sorted array replaces a size map and one state per candidate.
    let mut by_size = Vec::new();
    let mut stack = vec![folder];
    while let Some(parent) = stack.pop() {
        for &id in &tree.nodes[parent].children {
            check_cancelled(cancelled)?;
            let node = &tree.nodes[id];
            if node.directory {
                stack.push(id);
            } else if node.wof {
                skipped.wof += 1;
            } else if let Some(size) = node.logical.filter(|_| !node.skipped && !node.link) {
                by_size.push((size, id as u32));
            } else {
                skipped.other += 1;
            }
        }
    }
    by_size.sort_unstable();

    let sha256 = Sha256::new()?;
    let mut buffer = vec![0; HASH_CHUNK_SIZE];
    let mut changed = Vec::new();
    let mut matches = Vec::new();
    for peers in by_size
        .chunk_by(|a, b| a.0 == b.0)
        .filter(|peers| peers.len() > 1)
    {
        let size = peers[0].0;
        let whole = size <= (sample.head + sample.tail) as u64;
        let mut entries: Vec<Entry> = Vec::new();
        let mut links = HashMap::new();
        for &(_, id) in peers {
            check_cancelled(cancelled)?;
            let id = id as usize;
            let Ok(content) = open_candidate(tree, root, id) else {
                skipped.other += 1;
                continue;
            };
            let stamp = content.stamp;
            if !stamp.matches_snapshot(size, tree.nodes[id].modified()) {
                changed.push(id);
                continue;
            }
            let link = stamp.hardlink_identity();
            let known = link
                .and_then(|link| links.get(&link))
                .map(|&index: &usize| &entries[index])
                .filter(|entry| entry.stamp == stamp)
                .map(|entry| entry.key);
            let key = match known {
                Some(key) => key,
                None => match read_sample(&content, sample, &sha256, &mut buffer)? {
                    Some(key) => key,
                    None => {
                        skipped.other += 1;
                        continue;
                    }
                },
            };
            if let Some(link) = link {
                links.entry(link).or_insert(entries.len());
            }
            entries.push(Entry { id, stamp, key });
        }
        entries.sort_by_key(|entry| entry.key);
        for group in entries.chunk_by_mut(|a, b| a.key == b.key) {
            let first = group[0].stamp.identity;
            // Paths of one physical file are not copies, so their content is irrelevant.
            if group.iter().all(|entry| entry.stamp.identity == first) {
                continue;
            }
            if whole {
                matches.extend(group.iter().map(|e| (size, e.key, e.id, e.stamp)));
                continue;
            }
            let mut digests = HashMap::new();
            for entry in group {
                check_cancelled(cancelled)?;
                let digest = match digests.get(&entry.stamp.identity) {
                    Some(&digest) => digest,
                    None => match open_candidate(tree, root, entry.id) {
                        Ok(content) if content.stamp == entry.stamp => {
                            match digest_candidate(content, &sha256, &mut buffer, cancelled)? {
                                CandidateState::Hashed(_, digest) => digest,
                                CandidateState::Changed { .. } => {
                                    changed.push(entry.id);
                                    continue;
                                }
                                _ => {
                                    skipped.other += 1;
                                    continue;
                                }
                            }
                        }
                        Ok(content) if content.stamp.identity == entry.stamp.identity => {
                            changed.push(entry.id);
                            continue;
                        }
                        _ => {
                            skipped.other += 1;
                            continue;
                        }
                    },
                };
                digests.insert(entry.stamp.identity, digest);
                matches.push((size, digest, entry.id, entry.stamp));
            }
        }
    }

    // Like the shipped search, check every published file after the last content read.
    let same = |a: &(u64, Digest, usize, ContentStamp), b: &(u64, Digest, usize, ContentStamp)| {
        (a.0, a.1) == (b.0, b.1)
    };
    matches.sort_by_key(|&(size, digest, id, _)| (size, digest, id));
    let mut groups = Vec::new();
    for group in matches.chunk_by(same).filter(|group| group.len() > 1) {
        let mut current = Vec::with_capacity(group.len());
        for &(_, _, id, stamp) in group {
            check_cancelled(cancelled)?;
            match open_candidate(tree, root, id) {
                Ok(content) if content.stamp == stamp => {
                    current.push((id, stamp.hardlink_identity(), stamp.allocated));
                }
                Ok(content) if content.stamp.identity == stamp.identity => changed.push(id),
                _ => skipped.other += 1,
            }
        }
        if current.len() > 1 {
            groups.extend(duplicate_group(current, group[0].0, cancelled)?);
        }
    }
    groups.sort_by_key(|group| std::cmp::Reverse((group.allocated, group.size)));
    changed.sort_unstable();
    Ok(Found {
        groups,
        skipped,
        changed,
    })
}

fn read_sample(
    content: &Content,
    sample: Sample,
    sha256: &Sha256,
    buffer: &mut [u8],
) -> Result<Option<Digest>> {
    let size = content.stamp.size;
    let whole = size <= (sample.head + sample.tail) as u64;
    let head = if whole { size as usize } else { sample.head };
    let tail = if whole { 0 } else { sample.tail };
    let hash = sha256.start()?;
    for (offset, length) in [(0, head), (size - tail as u64, tail)] {
        let mut done = 0;
        while done < length {
            match content
                .file
                .seek_read(&mut buffer[done..length], offset + done as u64)
            {
                Ok(0) | Err(_) => return Ok(None),
                Ok(bytes) => done += bytes,
            }
        }
        hash.update(&buffer[..length])?;
    }
    if !content
        .current_stamp()
        .is_ok_and(|now| now == content.stamp)
    {
        return Ok(None);
    }
    hash.finish().map(Some)
}
