//! Search files in an immutable scan snapshot.

mod windows;

use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::io::Read;
use std::os::windows::fs::FileExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::scan::{node_path, Tree};
use windows::{Content, ContentStamp, FileIdentity, Sha256};

const HASH_CHUNK_SIZE: usize = 1024 * 1024;
/// Bytes read at each end before a file is hashed in full.
const SAMPLE_SIZE: usize = 4096;
/// Files up to this size are read once and whole, which costs no more than two samples.
const WHOLE_SIZE: usize = 64 * 1024;
const IMAGE_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "ico", "heic", "tif", "tiff", "psd", "avif",
];

type Result<T> = std::result::Result<T, String>;

pub enum Filter<'a> {
    Extension(&'a str),
    Images,
}

pub fn filter(
    tree: &Tree,
    folder_id: usize,
    filter: Filter<'_>,
    cancelled: &AtomicBool,
) -> Result<Vec<usize>> {
    let folder = tree
        .nodes
        .get(folder_id)
        .filter(|node| node.directory)
        .ok_or("Choose a directory to filter")?;
    let extension = match filter {
        Filter::Extension(value) => Some(extension_suffix(value)?),
        Filter::Images => None,
    };
    let mut files = Vec::new();
    for &id in &folder.children {
        check_cancelled(cancelled)?;
        let node = &tree.nodes[id];
        if node.directory {
            continue;
        }
        let matches = match &extension {
            Some(suffix) => matches_suffix(&node.name, suffix),
            None => is_image(&node.name),
        };
        if matches {
            files.push(id);
        }
    }
    check_cancelled(cancelled)?;
    Ok(files)
}

fn extension_suffix(value: &str) -> Result<String> {
    let value = value
        .trim_matches(|ch: char| ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch))
        .to_lowercase();
    let value = value.strip_prefix('.').unwrap_or(&value);
    if value.chars().count() > 254
        || value.split('.').any(str::is_empty)
        || value
            .chars()
            .any(|ch| ch < ' ' || "/\\:*\"?<>|".contains(ch))
    {
        return Err("Enter a valid file extension, such as pdf".into());
    }
    Ok(format!(".{value}"))
}

fn matches_suffix(name: &[u16], suffix: &str) -> bool {
    let (tail, has_surrogate) = match String::from_utf16(name) {
        Ok(name) => (name, false),
        Err(_) => {
            // A valid Unicode suffix can only match after the last unpaired surrogate.
            let mut tail = String::new();
            for unit in char::decode_utf16(name.iter().copied()) {
                match unit {
                    Ok(ch) => tail.push(ch),
                    Err(_) => tail.clear(),
                }
            }
            (tail, true)
        }
    };
    let lower = tail.to_lowercase();
    (has_surrogate || lower.len() > suffix.len()) && lower.ends_with(suffix)
}

fn is_image(name: &[u16]) -> bool {
    let Some(dot) = name.iter().rposition(|&unit| unit == 46) else {
        return false;
    };
    // Python splitext treats leading dots as part of the stem.
    if name[..dot].iter().all(|&unit| unit == 46) {
        return false;
    }
    IMAGE_EXTENSIONS.iter().any(|extension| {
        name[dot + 1..]
            .iter()
            .copied()
            .map(|unit| {
                if (65..=90).contains(&unit) {
                    unit + 32
                } else {
                    unit
                }
            })
            .eq(extension.encode_utf16())
    })
}

#[derive(Debug)]
pub struct DuplicateGroup {
    pub files: Vec<usize>,
    pub copies: usize,
    pub size: u64,
    pub allocated: Option<u64>,
    pub allocated_partial: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DuplicateSkips {
    pub other: usize,
    pub wof: usize,
}

#[derive(Debug)]
pub struct DuplicateSearch {
    pub groups: Vec<DuplicateGroup>,
    pub skipped: DuplicateSkips,
    pub changed: Vec<usize>,
    candidates: Arc<Vec<u32>>,
    snapshot_skips: DuplicateSkips,
    states: States,
}

impl DuplicateSearch {
    pub fn allocated(&self, id: usize) -> Option<u64> {
        match self.states.get(id) {
            Some(CandidateState::Hashed(stamp, _)) => stamp.allocated,
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum CandidateState {
    /// Accepted content that differs from the scan snapshot and has no full hash.
    Ready(ContentStamp),
    Hashed(ContentStamp, Digest),
    Changed {
        size: u64,
        stamp: ContentStamp,
    },
    Unavailable(Option<ContentStamp>),
}

/// States sorted by node ID. A candidate without one still matches the scan
/// snapshot and has no full hash, so most files need no entry.
#[derive(Clone, Debug, Default)]
struct States(Vec<(u32, CandidateState)>);

impl States {
    fn get(&self, id: usize) -> Option<&CandidateState> {
        self.0
            .binary_search_by_key(&id, |&(id, _)| id as usize)
            .ok()
            .map(|index| &self.0[index].1)
    }

    /// Adds at most one new state per candidate, replacing its earlier state.
    fn update(&mut self, mut updates: Vec<(u32, CandidateState)>) {
        if updates.is_empty() {
            return;
        }
        // The stable sort keeps an update ahead of the state it replaces.
        updates.append(&mut self.0);
        updates.sort_by_key(|&(id, _)| id);
        updates.dedup_by_key(|&mut (id, _)| id);
        updates.shrink_to_fit();
        self.0 = updates;
    }
}

#[derive(Default)]
struct RecheckScope {
    sizes: HashSet<u64>,
    published: HashSet<usize>,
    failed: HashSet<usize>,
}

impl RecheckScope {
    fn affects(scope: Option<&Self>, size: u64) -> bool {
        scope.is_none_or(|scope| scope.sizes.contains(&size))
    }
}

pub fn find_duplicates(
    tree: &Tree,
    root: &Path,
    folder_id: usize,
    cancelled: &AtomicBool,
) -> Result<DuplicateSearch> {
    let (candidates, skipped) = snapshot_candidates(tree, folder_id, cancelled)?;
    complete_search(
        tree,
        root,
        Arc::new(candidates),
        skipped,
        States::default(),
        None,
        cancelled,
    )
}

fn snapshot_candidates(
    tree: &Tree,
    folder_id: usize,
    cancelled: &AtomicBool,
) -> Result<(Vec<u32>, DuplicateSkips)> {
    let folder = tree
        .nodes
        .get(folder_id)
        .filter(|node| node.directory && !node.skipped)
        .ok_or("Choose a scanned folder")?;
    let mut candidates = Vec::new();
    let mut skipped = DuplicateSkips::default();
    let mut stack = vec![folder.children.iter()];
    while let Some(children) = stack.last_mut() {
        let Some(&id) = children.next() else {
            stack.pop();
            continue;
        };
        check_cancelled(cancelled)?;
        let node = &tree.nodes[id];
        if node.directory {
            if !node.children.is_empty() {
                stack.push(node.children.iter());
            }
        } else if node.wof {
            skipped.wof += 1;
        } else if node.logical == Some(0) {
            // Empty files are all equal, but they are not copies of anything.
        } else if node.logical.is_some() && !node.skipped && !node.link {
            candidates.push(u32::try_from(id).map_err(|_| "Too many files to search")?);
        } else {
            skipped.other += 1;
        }
    }
    candidates.shrink_to_fit();
    Ok((candidates, skipped))
}

pub fn recheck_duplicates(
    tree: &Tree,
    root: &Path,
    previous: &DuplicateSearch,
    cancelled: &AtomicBool,
) -> Result<DuplicateSearch> {
    check_cancelled(cancelled)?;
    let mut scope = RecheckScope::default();
    for group in &previous.groups {
        for &id in &group.files {
            check_cancelled(cancelled)?;
            scope.published.insert(id);
        }
    }
    let mut updates = Vec::with_capacity(previous.changed.len());
    for &id in &previous.changed {
        check_cancelled(cancelled)?;
        let Some(&CandidateState::Changed { size, stamp }) = previous.states.get(id) else {
            unreachable!("changed candidate must have a changed state");
        };
        scope.sizes.insert(size);
        let state = match open_candidate(tree, root, id) {
            Ok(content) if content.stamp.identity == stamp.identity => {
                scope.sizes.insert(content.stamp.size);
                CandidateState::Ready(content.stamp)
            }
            _ => {
                scope.failed.insert(id);
                CandidateState::Unavailable(Some(stamp))
            }
        };
        updates.push((id as u32, state));
    }
    let mut states = previous.states.clone();
    states.update(updates);

    complete_search(
        tree,
        root,
        Arc::clone(&previous.candidates),
        previous.snapshot_skips,
        states,
        Some(&scope),
        cancelled,
    )
}

fn complete_search(
    tree: &Tree,
    root: &Path,
    candidates: Arc<Vec<u32>>,
    snapshot_skips: DuplicateSkips,
    mut states: States,
    scope: Option<&RecheckScope>,
    cancelled: &AtomicBool,
) -> Result<DuplicateSearch> {
    let by_size = candidates_by_size(tree, &candidates, &states, scope, cancelled)?;
    let mut reader = Reader {
        tree,
        root,
        hasher: None,
        cancelled,
    };
    let mut updates = Vec::new();
    for peers in by_size.chunk_by(|a, b| a.size == b.size) {
        if peers.len() < 2 || !RecheckScope::affects(scope, peers[0].size) {
            continue;
        }
        let samples = reader.sample_peers(peers, &candidates, &states, &mut updates)?;
        #[cfg(test)]
        tests::reached(tests::Stage::Sampled);
        reader.hash_matches(samples, &states, &mut updates)?;
    }
    drop(reader);
    states.update(updates);
    #[cfg(test)]
    tests::reached(tests::Stage::Hashed);
    publish(
        tree,
        root,
        candidates,
        &by_size,
        snapshot_skips,
        states,
        scope,
        cancelled,
    )
}

/// A candidate's size and its index in the candidate list.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
struct SizeEntry {
    size: u64,
    index: u32,
}

/// Sorts candidates by size, keeping their encounter order within one size.
fn candidates_by_size(
    tree: &Tree,
    candidates: &[u32],
    states: &States,
    scope: Option<&RecheckScope>,
    cancelled: &AtomicBool,
) -> Result<Vec<SizeEntry>> {
    let mut by_size = Vec::new();
    for (index, &id) in candidates.iter().enumerate() {
        check_cancelled(cancelled)?;
        let id = id as usize;
        let state = states.get(id);
        let size = match state {
            Some(CandidateState::Hashed(stamp, _) | CandidateState::Ready(stamp)) => stamp.size,
            Some(CandidateState::Changed { .. }) => continue,
            Some(CandidateState::Unavailable(Some(stamp))) => stamp.size,
            Some(CandidateState::Unavailable(None)) | None => {
                tree.nodes[id].logical.expect("duplicate candidate size")
            }
        };
        let included = match state {
            Some(CandidateState::Hashed(..)) => true,
            Some(CandidateState::Unavailable(_)) => scope
                .is_some_and(|scope| scope.sizes.contains(&size) && !scope.failed.contains(&id)),
            _ => RecheckScope::affects(scope, size),
        };
        if included {
            by_size.push(SizeEntry {
                size,
                index: index as u32,
            });
        }
    }
    by_size.sort_unstable();
    Ok(by_size)
}

/// One readable file and the hash of its first and last bytes, or of all its
/// bytes if the sample covers them.
struct Sampled {
    key: Digest,
    index: u32,
    id: u32,
    stamp: ContentStamp,
}

struct Reader<'a> {
    tree: &'a Tree,
    root: &'a Path,
    hasher: Option<(Sha256, Vec<u8>)>,
    cancelled: &'a AtomicBool,
}

impl Reader<'_> {
    fn hasher(&mut self) -> Result<(&Sha256, &mut [u8])> {
        let (sha256, buffer) = match &mut self.hasher {
            Some(hasher) => hasher,
            slot => slot.insert((Sha256::new()?, vec![0; HASH_CHUNK_SIZE])),
        };
        Ok((sha256, buffer))
    }

    /// Samples files of one size and records those that changed or cannot be read.
    fn sample_peers(
        &mut self,
        peers: &[SizeEntry],
        candidates: &[u32],
        states: &States,
        updates: &mut Vec<(u32, CandidateState)>,
    ) -> Result<Vec<Sampled>> {
        let mut samples: Vec<Sampled> = Vec::with_capacity(peers.len());
        let mut links = HashMap::new();
        for &SizeEntry { size, index } in peers {
            check_cancelled(self.cancelled)?;
            let id = candidates[index as usize];
            let baseline = match states.get(id as usize) {
                Some(&CandidateState::Hashed(stamp, digest)) if sample_covers(size) => {
                    // Publication checks this file again, as it does for every reused hash.
                    samples.push(Sampled {
                        key: digest,
                        index,
                        id,
                        stamp,
                    });
                    continue;
                }
                Some(CandidateState::Hashed(stamp, _) | CandidateState::Ready(stamp)) => {
                    Some(*stamp)
                }
                Some(CandidateState::Unavailable(stamp)) => *stamp,
                _ => None,
            };
            let content = match open_expected(self.tree, self.root, id, size, baseline) {
                Ok(content) => content,
                Err(state) => {
                    updates.push((id, state));
                    continue;
                }
            };
            let stamp = content.stamp;
            let link = stamp.hardlink_identity();
            let known = link
                .and_then(|link| links.get(&link))
                .map(|&position: &usize| &samples[position])
                .filter(|sample| sample.stamp == stamp)
                .map(|sample| sample.key);
            let key = match known {
                Some(key) => key,
                None => {
                    let (sha256, buffer) = self.hasher()?;
                    match sample_candidate(&content, sha256, buffer)? {
                        Ok(key) => key,
                        Err(state) => {
                            updates.push((id, state));
                            continue;
                        }
                    }
                }
            };
            if let Some(link) = link {
                links.insert(link, samples.len());
            }
            samples.push(Sampled {
                key,
                index,
                id,
                stamp,
            });
        }
        samples.sort_unstable_by_key(|sample| (sample.key, sample.index));
        Ok(samples)
    }

    /// Fully hashes files whose samples match. A sample alone never proves equality.
    fn hash_matches(
        &mut self,
        samples: Vec<Sampled>,
        states: &States,
        updates: &mut Vec<(u32, CandidateState)>,
    ) -> Result<()> {
        for group in samples.chunk_by(|a, b| a.key == b.key) {
            let link = group[0].stamp.hardlink_identity();
            // Paths of one physical file are not copies, so a full read is useless.
            let single = group.len() == 1
                || link.is_some()
                    && group
                        .iter()
                        .all(|sample| sample.stamp.hardlink_identity() == link);
            let mut links = HashMap::new();
            for sample in group {
                check_cancelled(self.cancelled)?;
                let &Sampled { key, id, stamp, .. } = sample;
                let state = states.get(id as usize);
                if single {
                    // Content that replaced the snapshot needs its stamp for later checks.
                    if let Some(CandidateState::Ready(_) | CandidateState::Unavailable(_)) = state {
                        updates.push((id, CandidateState::Ready(stamp)));
                    }
                    continue;
                }
                let link = stamp.hardlink_identity();
                let known = match state {
                    _ if sample_covers(stamp.size) => Some(key),
                    Some(&CandidateState::Hashed(_, digest)) => Some(digest),
                    _ => link
                        .and_then(|link| links.get(&link))
                        .filter(|(expected, _)| *expected == stamp)
                        .map(|&(_, digest)| digest),
                };
                let state = match known {
                    Some(digest) => CandidateState::Hashed(stamp, digest),
                    None => {
                        match open_expected(self.tree, self.root, id, stamp.size, Some(stamp)) {
                            Ok(content) => {
                                let cancelled = self.cancelled;
                                let (sha256, buffer) = self.hasher()?;
                                digest_candidate(content, sha256, buffer, cancelled)?
                            }
                            Err(state) => state,
                        }
                    }
                };
                if let (Some(link), CandidateState::Hashed(stamp, digest)) = (link, state) {
                    links.insert(link, (stamp, digest));
                }
                updates.push((id, state));
            }
        }
        Ok(())
    }
}

/// Checks every file read by this pass after its last content read, then groups
/// full hashes. The pass never rereads a changed file.
#[allow(clippy::too_many_arguments)]
fn publish(
    tree: &Tree,
    root: &Path,
    candidates: Arc<Vec<u32>>,
    by_size: &[SizeEntry],
    snapshot_skips: DuplicateSkips,
    mut states: States,
    scope: Option<&RecheckScope>,
    cancelled: &AtomicBool,
) -> Result<DuplicateSearch> {
    let mut groups = Vec::new();
    let mut updates = Vec::new();
    for peers in by_size.chunk_by(|a, b| a.size == b.size) {
        let size = peers[0].size;
        let affected = RecheckScope::affects(scope, size);
        let mut by_digest = Buckets::default();
        for peer in peers {
            check_cancelled(cancelled)?;
            let id = candidates[peer.index as usize];
            let state = states.get(id as usize).copied();
            let expected = match state {
                Some(CandidateState::Ready(stamp) | CandidateState::Hashed(stamp, _)) => {
                    Some(stamp)
                }
                // A unique size was never read, so there is nothing to check. A recheck
                // keeps only sizes whose files were read before or just now.
                None if peers.len() > 1 || scope.is_some() => None,
                _ => continue,
            };
            if affected || scope.is_some_and(|scope| scope.published.contains(&(id as usize))) {
                if let Err(state) = open_expected(tree, root, id, size, expected) {
                    updates.push((id, state));
                    continue;
                }
            }
            if let Some(CandidateState::Hashed(stamp, digest)) = state {
                by_digest.push(
                    digest,
                    (id as usize, stamp.hardlink_identity(), stamp.allocated),
                );
            }
        }
        for (_, matches) in by_digest.entries {
            check_cancelled(cancelled)?;
            if size != 0 && matches.len() > 1 {
                if let Some(group) = duplicate_group(matches, size, cancelled)? {
                    groups.push(group);
                }
            }
        }
    }
    states.update(updates);

    let mut skipped = snapshot_skips;
    let mut changed = Vec::new();
    for &id in candidates.iter() {
        check_cancelled(cancelled)?;
        match states.get(id as usize) {
            Some(CandidateState::Unavailable(_)) => skipped.other += 1,
            Some(CandidateState::Changed { .. }) => changed.push(id as usize),
            _ => {}
        }
    }
    groups.sort_by_key(|group| std::cmp::Reverse((group.allocated, group.size)));
    check_cancelled(cancelled)?;
    Ok(DuplicateSearch {
        groups,
        skipped,
        changed,
        candidates,
        snapshot_skips,
        states,
    })
}

/// Opens a file that must match a known stamp or, without one, the scan
/// snapshot. Otherwise returns the candidate's new state.
fn open_expected(
    tree: &Tree,
    root: &Path,
    id: u32,
    size: u64,
    expected: Option<ContentStamp>,
) -> std::result::Result<Content, CandidateState> {
    let id = id as usize;
    let Ok(content) = open_candidate(tree, root, id) else {
        return Err(CandidateState::Unavailable(expected));
    };
    let stamp = content.stamp;
    if expected.is_some_and(|expected| stamp.identity != expected.identity) {
        return Err(CandidateState::Unavailable(expected));
    }
    let unchanged = expected.map_or_else(
        || stamp.matches_snapshot(size, tree.nodes[id].modified()),
        |expected| stamp == expected,
    );
    if unchanged {
        Ok(content)
    } else {
        Err(CandidateState::Changed { size, stamp })
    }
}

fn open_candidate(tree: &Tree, root: &Path, id: usize) -> std::io::Result<Content> {
    let node = &tree.nodes[id];
    let snapshot = (node.reference != 0).then_some((tree.serial, node.reference));
    Content::open(&node_path(root, &tree.nodes, id), snapshot)
}

// Keep the encounter order for equal-ranked groups, matching Python's ordered dictionaries.
struct Buckets<K, V> {
    indexes: HashMap<K, usize>,
    entries: Vec<(K, Vec<V>)>,
}

impl<K, V> Default for Buckets<K, V> {
    fn default() -> Self {
        Self {
            indexes: HashMap::new(),
            entries: Vec::new(),
        }
    }
}

impl<K: Copy + Eq + Hash, V> Buckets<K, V> {
    fn push(&mut self, key: K, value: V) {
        let index = *self.indexes.entry(key).or_insert_with(|| {
            self.entries.push((key, Vec::new()));
            self.entries.len() - 1
        });
        self.entries[index].1.push(value);
    }
}

type Match = (usize, Option<FileIdentity>, Option<u64>);

#[derive(Eq, Hash, PartialEq)]
enum CopyKey {
    File(FileIdentity),
    Path(usize),
}

fn duplicate_group(
    matches: Vec<Match>,
    size: u64,
    cancelled: &AtomicBool,
) -> Result<Option<DuplicateGroup>> {
    let mut allocations = HashMap::new();
    let mut files = Vec::with_capacity(matches.len());
    for (id, identity, allocated) in matches {
        check_cancelled(cancelled)?;
        let key = identity.map_or(CopyKey::Path(id), CopyKey::File);
        let allocation = allocations.entry(key).or_insert(None);
        *allocation = allocation.or(allocated);
        files.push(id);
    }
    let copies = allocations.len();
    if copies < 2 {
        return Ok(None);
    }
    let mut total = 0u64;
    let mut measured = 0;
    for bytes in allocations.into_values() {
        check_cancelled(cancelled)?;
        if let Some(bytes) = bytes {
            total = total
                .checked_add(bytes)
                .ok_or("Duplicate allocation exceeds 64-bit range")?;
            measured += 1;
        }
    }
    Ok(Some(DuplicateGroup {
        files,
        copies,
        size,
        allocated: (measured != 0).then_some(total),
        allocated_partial: measured != copies,
    }))
}

type Digest = [u8; 32];

fn digest_candidate(
    mut content: Content,
    sha256: &Sha256,
    buffer: &mut [u8],
    cancelled: &AtomicBool,
) -> Result<CandidateState> {
    #[cfg(test)]
    tests::FULL_READS.set(tests::FULL_READS.get() + 1);
    let stamp = content.stamp;
    let changed = CandidateState::Changed {
        size: stamp.size,
        stamp,
    };
    let hash = sha256.start()?;
    let mut total = 0;
    loop {
        check_cancelled(cancelled)?;
        let Ok(bytes) = content.file.read(buffer) else {
            return Ok(CandidateState::Unavailable(Some(stamp)));
        };
        if bytes == 0 {
            break;
        }
        total += bytes as u64;
        if total > stamp.size {
            return Ok(changed);
        }
        hash.update(&buffer[..bytes])?;
    }
    match content.current_stamp() {
        Ok(current) if total == stamp.size && current == stamp => {
            Ok(CandidateState::Hashed(stamp, hash.finish()?))
        }
        Ok(_) => Ok(changed),
        Err(_) => Ok(CandidateState::Unavailable(Some(stamp))),
    }
}

fn sample_covers(size: u64) -> bool {
    size <= WHOLE_SIZE as u64
}

/// Hashes the first and last `SAMPLE_SIZE` bytes, or all bytes of a small file.
fn sample_candidate(
    content: &Content,
    sha256: &Sha256,
    buffer: &mut [u8],
) -> Result<std::result::Result<Digest, CandidateState>> {
    let stamp = content.stamp;
    let changed = CandidateState::Changed {
        size: stamp.size,
        stamp,
    };
    let (head, tail) = if sample_covers(stamp.size) {
        (stamp.size as usize, 0)
    } else {
        (SAMPLE_SIZE, SAMPLE_SIZE)
    };
    let hash = sha256.start()?;
    for (offset, length) in [(0, head), (stamp.size - tail as u64, tail)] {
        let mut done = 0;
        while done < length {
            match content
                .file
                .seek_read(&mut buffer[done..length], offset + done as u64)
            {
                Ok(0) => return Ok(Err(changed)),
                Ok(bytes) => done += bytes,
                Err(_) => return Ok(Err(CandidateState::Unavailable(Some(stamp)))),
            }
        }
        hash.update(&buffer[..length])?;
    }
    match content.current_stamp() {
        Ok(current) if current == stamp => Ok(Ok(hash.finish()?)),
        Ok(_) => Ok(Err(changed)),
        Err(_) => Ok(Err(CandidateState::Unavailable(Some(stamp)))),
    }
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<()> {
    if cancelled.load(Ordering::Relaxed) {
        return Err("Search cancelled".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::Node;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicUsize;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn filter_preserves_folder_scope_and_python_extension_rules() {
        let mut tree = tree();
        let folder = add(&mut tree, 0, "folder", None);
        let pdf = add(&mut tree, folder, "invoice.PDF", Some(0));
        add(&mut tree, folder, ".pdf", Some(0));
        let archive = add(&mut tree, folder, "report.TAR.GZ", Some(0));
        let image = add(&mut tree, folder, ".visible.AvIf", Some(0));
        add(&mut tree, folder, "..png", Some(0));
        add(&mut tree, folder, "photos.png", None);
        add(&mut tree, 0, "outside.pdf", Some(0));
        let nested = add(&mut tree, folder, "nested", None);
        add(&mut tree, nested, "nested.pdf", Some(0));

        let cancel = AtomicBool::new(false);
        let matches = |filter_kind| filter(&tree, folder, filter_kind, &cancel);
        assert_eq!(matches(Filter::Extension(" .PdF ")).unwrap(), [pdf]);
        assert_eq!(matches(Filter::Extension("tar.gz")).unwrap(), [archive]);
        assert_eq!(matches(Filter::Images).unwrap(), [image]);
        for invalid in ["", ".", "..pdf", "tar..gz", "../pdf", "doc:", "a\0b"] {
            assert!(matches(Filter::Extension(invalid)).is_err(), "{invalid:?}");
        }
        assert!(filter(&tree, pdf, Filter::Images, &cancel).is_err());
        assert!(filter(&tree, usize::MAX, Filter::Images, &cancel).is_err());
        assert!(matches_suffix(&[0xd800, 46, 112, 100, 102], ".pdf"));
        assert!(!matches_suffix(&[97, 46, 0xd800], ".\u{fffd}"));
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(matches(Filter::Images).unwrap_err(), "Search cancelled");
    }

    #[test]
    fn duplicates_hash_only_snapshot_candidates_in_selected_subtree() {
        let root = TempRoot::new();
        let mut tree = tree();
        let folder = add(&mut tree, 0, "folder", None);
        let nested = add(&mut tree, folder, "nested", None);
        let first = add(&mut tree, folder, "first.txt", Some(3));
        let second = add(
            &mut tree,
            nested,
            "\u{432}\u{442}\u{43e}\u{440}\u{430}\u{44f}.txt",
            Some(3),
        );
        let different = add(&mut tree, folder, "different.txt", Some(3));
        let changed = add(&mut tree, folder, "changed.txt", Some(3));
        let outside = add(&mut tree, 0, "outside.txt", Some(3));
        let unavailable = add(&mut tree, folder, "missing.txt", Some(3));
        let unique = add(&mut tree, folder, "unique.txt", Some(5));
        let link = add(&mut tree, folder, "link.txt", Some(3));
        tree.nodes[link].link = true;
        fs::create_dir_all(node_path(&root.0, &tree.nodes, nested)).unwrap();
        for id in [first, second, changed, outside] {
            fs::write(node_path(&root.0, &tree.nodes, id), b"abc").unwrap();
        }
        tree.nodes[changed].set_modified(Some(0));
        fs::write(node_path(&root.0, &tree.nodes, different), b"xyz").unwrap();
        fs::write(
            node_path(&root.0, &tree.nodes, folder).join("unscanned.txt"),
            b"abc",
        )
        .unwrap();
        assert!(!node_path(&root.0, &tree.nodes, unavailable).exists());
        assert!(!node_path(&root.0, &tree.nodes, unique).exists());

        let cancel = AtomicBool::new(false);
        let DuplicateSearch {
            groups,
            skipped,
            changed: changed_ids,
            ..
        } = find_duplicates(&tree, &root.0, folder, &cancel).unwrap();
        assert_eq!(changed_ids, [changed]);
        let [group] = groups.as_slice() else {
            panic!("expected one group, got {groups:?}");
        };
        assert_eq!(group.files, [second, first]);
        assert_eq!(
            (group.copies, group.size, skipped.other, skipped.wof),
            (2, 3, 2, 0)
        );
        assert!(!group.allocated_partial);
        let DuplicateSearch { groups, .. } = find_duplicates(&tree, &root.0, 0, &cancel).unwrap();
        assert_eq!(groups[0].copies, 3);
        assert!(find_duplicates(&tree, &root.0, first, &cancel).is_err());
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(
            find_duplicates(&tree, &root.0, folder, &cancel).unwrap_err(),
            "Search cancelled"
        );
    }

    #[test]
    fn empty_files_are_not_duplicates() {
        let root = TempRoot::new();
        let mut tree = tree();
        for (name, size) in [("a", 0), ("b", 0), ("emptied-a", 3), ("emptied-b", 3)] {
            let id = add(&mut tree, 0, name, Some(size));
            fs::write(node_path(&root.0, &tree.nodes, id), b"").unwrap();
        }
        let cancel = AtomicBool::new(false);
        let found = find_duplicates(&tree, &root.0, 0, &cancel).unwrap();
        assert!(found.groups.is_empty());
        assert_eq!(found.skipped, DuplicateSkips::default());
        assert_eq!(found.changed.len(), 2);
        let retried = recheck_duplicates(&tree, &root.0, &found, &cancel).unwrap();
        assert!(retried.groups.is_empty() && retried.changed.is_empty());
    }

    #[test]
    fn reading_a_file_does_not_block_moving_or_deleting_it() {
        let root = TempRoot::new();
        let path = root.0.join("file");
        let moved = root.0.join("moved");
        fs::write(&path, b"abc").unwrap();
        let content = Content::open(&path, None).unwrap();
        fs::rename(&path, &moved).unwrap();
        fs::remove_file(&moved).unwrap();
        assert!(Content::open(&moved, None).is_err());
        drop(content);
    }

    #[test]
    fn recheck_moves_changed_candidates_to_cached_and_previously_unread_sizes() {
        let root = TempRoot::new();
        let mut tree = tree();
        let cached_match = add(&mut tree, 0, "cached-match", Some(3));
        let cached_different = add(&mut tree, 0, "cached-different", Some(3));
        let cached_joiner = add(&mut tree, 0, "cached-joiner", Some(2));
        let unread_joiner = add(&mut tree, 0, "unread-joiner", Some(2));
        let old_peer = add(&mut tree, 0, "old-peer", Some(2));
        let unread_match = add(&mut tree, 0, "unread-match", Some(4));
        for (id, bytes) in [
            (cached_match, &b"abc"[..]),
            (cached_different, &b"xyz"[..]),
            (cached_joiner, &b"abc"[..]),
            (unread_joiner, &b"abcd"[..]),
            (old_peer, &b"ab"[..]),
            (unread_match, &b"abcd"[..]),
        ] {
            fs::write(node_path(&root.0, &tree.nodes, id), bytes).unwrap();
        }

        let cancel = AtomicBool::new(false);
        let initial = find_duplicates(&tree, &root.0, 0, &cancel).unwrap();
        assert!(initial.groups.is_empty());
        assert_eq!(initial.changed, [cached_joiner, unread_joiner]);
        assert!(!initial.states.get(unread_match).is_some());
        // Files read without finding a match keep no state.
        assert!(initial.states.get(cached_match).is_none());

        let retried = recheck_duplicates(&tree, &root.0, &initial, &cancel).unwrap();
        assert!(retried.changed.is_empty());
        assert_eq!(retried.skipped, DuplicateSkips::default());
        assert_eq!(retried.groups.len(), 2);
        let files = |size| {
            retried
                .groups
                .iter()
                .find(|group| group.size == size)
                .unwrap()
                .files
                .as_slice()
        };
        assert_eq!(files(4), [unread_joiner, unread_match]);
        assert_eq!(files(3), [cached_match, cached_joiner]);
        assert_eq!(
            retried.allocated(cached_match),
            Content::open(&node_path(&root.0, &tree.nodes, cached_match), None)
                .unwrap()
                .stamp
                .allocated
        );
    }

    #[test]
    fn batch_omits_invalidated_cached_hashes_and_does_not_retry_them_automatically() {
        let root = TempRoot::new();
        let mut tree = tree();
        let cached = add(&mut tree, 0, "cached", Some(3));
        let stable = add(&mut tree, 0, "stable", Some(3));
        let changed = add(&mut tree, 0, "changed", Some(3));
        let unavailable = add(&mut tree, 0, "unavailable", Some(3));
        for (id, bytes) in [
            (cached, &b"abc"[..]),
            (stable, &b"abc"[..]),
            (changed, &b"abcd"[..]),
            (unavailable, &b"abcd"[..]),
        ] {
            fs::write(node_path(&root.0, &tree.nodes, id), bytes).unwrap();
        }
        let cancel = AtomicBool::new(false);
        let initial = find_duplicates(&tree, &root.0, 0, &cancel).unwrap();
        assert_eq!(initial.groups[0].files, [cached, stable]);
        assert_eq!(initial.changed, [changed, unavailable]);

        fs::write(node_path(&root.0, &tree.nodes, cached), b"xyz").unwrap();
        fs::remove_file(node_path(&root.0, &tree.nodes, unavailable)).unwrap();
        fs::write(node_path(&root.0, &tree.nodes, changed), b"abc").unwrap();
        let retried = recheck_duplicates(&tree, &root.0, &initial, &cancel).unwrap();
        assert_eq!(retried.groups[0].files, [stable, changed]);
        assert_eq!(retried.changed, [cached]);
        assert_eq!(retried.skipped.other, 1);
        assert_eq!(initial.groups[0].files, [cached, stable]);

        cancel.store(true, Ordering::Relaxed);
        assert_eq!(
            recheck_duplicates(&tree, &root.0, &retried, &cancel).unwrap_err(),
            "Search cancelled"
        );
        assert_eq!(retried.changed, [cached]);
        cancel.store(false, Ordering::Relaxed);
        let next = recheck_duplicates(&tree, &root.0, &retried, &cancel).unwrap();
        assert!(next.changed.is_empty());
        assert_eq!(next.groups[0].files, [stable, changed]);
        assert_eq!(next.skipped.other, 1);
    }

    #[test]
    fn publication_detects_a_change_after_hashing_and_recheck_rejects_replacement() {
        let root = TempRoot::new();
        let mut tree = tree();
        let first = add(&mut tree, 0, "first", Some(3));
        let second = add(&mut tree, 0, "second", Some(3));
        let first_path = node_path(&root.0, &tree.nodes, first);
        fs::write(&first_path, b"abc").unwrap();
        fs::write(node_path(&root.0, &tree.nodes, second), b"abc").unwrap();
        let cancel = AtomicBool::new(false);
        let hashed = find_duplicates(&tree, &root.0, 0, &cancel).unwrap();
        assert_eq!(hashed.groups[0].files, [first, second]);

        fs::write(&first_path, b"abcd").unwrap();
        let published = complete_search(
            &tree,
            &root.0,
            hashed.candidates,
            hashed.snapshot_skips,
            hashed.states,
            None,
            &cancel,
        )
        .unwrap();
        assert!(published.groups.is_empty());
        assert_eq!(published.changed, [first]);
        assert_eq!(published.skipped, DuplicateSkips::default());

        fs::rename(&first_path, root.0.join("old-first")).unwrap();
        fs::write(&first_path, b"abc").unwrap();
        let retried = recheck_duplicates(&tree, &root.0, &published, &cancel).unwrap();
        assert!(retried.groups.is_empty());
        assert!(retried.changed.is_empty());
        assert_eq!(retried.skipped.other, 1);
    }

    #[test]
    fn recheck_validates_published_groups_outside_the_retried_sizes() {
        let root = TempRoot::new();
        let mut tree = tree();
        let first = add(&mut tree, 0, "first", Some(3));
        let second = add(&mut tree, 0, "second", Some(3));
        let third = add(&mut tree, 0, "third", Some(3));
        let changed = add(&mut tree, 0, "changed", Some(5));
        let stable = add(&mut tree, 0, "stable", Some(5));
        for id in [first, second, third] {
            fs::write(node_path(&root.0, &tree.nodes, id), b"abc").unwrap();
        }
        fs::write(node_path(&root.0, &tree.nodes, changed), b"abcd").unwrap();
        fs::write(node_path(&root.0, &tree.nodes, stable), b"abcde").unwrap();
        let cancel = AtomicBool::new(false);
        let initial = find_duplicates(&tree, &root.0, 0, &cancel).unwrap();
        assert_eq!(initial.groups[0].files, [first, second, third]);
        assert_eq!(initial.changed, [changed]);

        fs::write(node_path(&root.0, &tree.nodes, first), b"xyz").unwrap();
        let retried = recheck_duplicates(&tree, &root.0, &initial, &cancel).unwrap();
        assert_eq!(retried.changed, [first]);
        assert_eq!(retried.groups[0].files, [second, third]);
        assert_eq!(retried.skipped, DuplicateSkips::default());
    }

    #[test]
    fn recheck_can_hash_an_available_peer_previously_skipped_at_that_size() {
        let root = TempRoot::new();
        let mut tree = tree();
        let changed = add(&mut tree, 0, "changed", Some(2));
        let old_peer = add(&mut tree, 0, "old-peer", Some(2));
        let stable = add(&mut tree, 0, "stable", Some(3));
        let missing = add(&mut tree, 0, "missing", Some(3));
        for (id, bytes) in [
            (changed, &b"abc"[..]),
            (old_peer, &b"ab"[..]),
            (stable, &b"xyz"[..]),
        ] {
            fs::write(node_path(&root.0, &tree.nodes, id), bytes).unwrap();
        }
        let cancel = AtomicBool::new(false);
        let initial = find_duplicates(&tree, &root.0, 0, &cancel).unwrap();
        assert!(initial.groups.is_empty());
        assert_eq!(initial.changed, [changed]);
        assert_eq!(initial.skipped.other, 1);

        fs::write(node_path(&root.0, &tree.nodes, missing), b"abc").unwrap();
        let retried = recheck_duplicates(&tree, &root.0, &initial, &cancel).unwrap();
        assert_eq!(retried.groups[0].files, [changed, missing]);
        assert!(retried.changed.is_empty());
        assert_eq!(retried.skipped, DuplicateSkips::default());
    }

    #[test]
    fn duplicate_paths_keep_hardlink_aliases_without_counting_them_as_copies() {
        let root = TempRoot::new();
        let mut tree = tree();
        let nested_name = "\u{1f4c1}".repeat(50);
        let level1 = add(&mut tree, 0, &nested_name, None);
        let level2 = add(&mut tree, level1, &nested_name, None);
        let level3 = add(&mut tree, level2, &nested_name, None);
        let source = add(&mut tree, level3, "source.bin", Some(8192));
        let alias = add(&mut tree, level3, "alias.bin", Some(8192));
        let source_path = node_path(&root.0, &tree.nodes, source);
        let alias_path = node_path(&root.0, &tree.nodes, alias);
        fs::create_dir_all(source_path.parent().unwrap()).unwrap();
        fs::write(&source_path, vec![1; 8192]).unwrap();
        fs::hard_link(&source_path, &alias_path).unwrap();

        let cancel = AtomicBool::new(false);
        let DuplicateSearch {
            groups, skipped, ..
        } = find_duplicates(&tree, &root.0, level3, &cancel).unwrap();
        assert!(groups.is_empty());
        assert_eq!(skipped, DuplicateSkips::default());

        let copy = add(&mut tree, level3, "copy.bin", Some(8192));
        let copy_path = node_path(&root.0, &tree.nodes, copy);
        fs::copy(&source_path, &copy_path).unwrap();
        let expected = Content::open(&source_path, None)
            .unwrap()
            .stamp
            .allocated
            .unwrap()
            + Content::open(&copy_path, None)
                .unwrap()
                .stamp
                .allocated
                .unwrap();
        let DuplicateSearch { groups, .. } =
            find_duplicates(&tree, &root.0, level3, &cancel).unwrap();
        assert_eq!(groups[0].files, [source, alias, copy]);
        assert_eq!(groups[0].copies, 2);
        assert_eq!(groups[0].allocated, Some(expected));
    }

    #[test]
    fn matching_samples_never_replace_the_full_hash() {
        let root = TempRoot::new();
        let mut tree = tree();
        let mut expected = Vec::new();
        for size in [
            2 * SAMPLE_SIZE + 1,
            WHOLE_SIZE,
            WHOLE_SIZE + 1,
            100_000,
            2 * HASH_CHUNK_SIZE + 7,
        ] {
            let mut add_file = |name: &str, bytes: &[u8]| {
                let id = add(
                    &mut tree,
                    0,
                    &format!("{name}-{size}"),
                    Some(bytes.len() as u64),
                );
                fs::write(node_path(&root.0, &tree.nodes, id), bytes).unwrap();
                id
            };
            let same = vec![1; size];
            let first = add_file("first", &same);
            let positions = [0, SAMPLE_SIZE - 1, SAMPLE_SIZE, size / 2, size - 1];
            for (index, position) in positions.into_iter().enumerate() {
                let mut bytes = same.clone();
                bytes[position] = 2 + index as u8;
                add_file(&format!("different-{index}"), &bytes);
            }
            expected.push((size as u64, vec![first, add_file("second", &same)]));
        }
        let found = find_duplicates(&tree, &root.0, 0, &AtomicBool::new(false)).unwrap();
        let mut groups: Vec<_> = found
            .groups
            .into_iter()
            .map(|group| (group.size, group.files))
            .collect();
        groups.sort();
        assert_eq!(groups, expected);
        assert!(found.changed.is_empty());
        assert_eq!(found.skipped, DuplicateSkips::default());
    }

    #[test]
    fn changes_and_replacements_during_the_search_are_never_published() {
        for size in [3usize, 100_000] {
            for stage in [Stage::Sampled, Stage::Hashed] {
                let root = TempRoot::new();
                let mut tree = tree();
                let mut add_file = |name: &str, byte: u8| {
                    let id = add(&mut tree, 0, name, Some(size as u64));
                    let path = node_path(&root.0, &tree.nodes, id);
                    fs::write(&path, vec![byte; size]).unwrap();
                    let content = Content::open(&path, None).unwrap();
                    let (serial, reference) = content.stamp.snapshot();
                    tree.serial = serial;
                    tree.nodes[id].reference = reference;
                    let modified = fs::metadata(&path).unwrap().modified().unwrap();
                    let modified = modified.duration_since(UNIX_EPOCH).unwrap().as_millis();
                    tree.nodes[id].set_modified(Some(modified as i64));
                    (id, path)
                };
                let (first, _) = add_file("first", 1);
                let (second, _) = add_file("second", 1);
                let (changed, changed_path) = add_file("changed", 1);
                let (_, replaced_path) = add_file("replaced", 1);
                let (_, removed_path) = add_file("removed", 1);
                // These match nothing, so only their samples were read.
                let (unmatched, unmatched_path) = add_file("unmatched", 2);
                let (_, unmatched_replaced_path) = add_file("unmatched-replaced", 3);
                let (stable, _) = add_file("stable", 4);
                let saved = root.0.join("saved");
                fs::create_dir(&saved).unwrap();

                at_stage(stage, move || {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    fs::write(&changed_path, vec![9; size]).unwrap();
                    fs::write(&unmatched_path, vec![1; size]).unwrap();
                    for path in [replaced_path, unmatched_replaced_path] {
                        let modified = fs::metadata(&path).unwrap().modified().unwrap();
                        let bytes = fs::read(&path).unwrap();
                        fs::rename(&path, saved.join(path.file_name().unwrap())).unwrap();
                        // A replacement with the same content and time is still another file.
                        fs::write(&path, bytes).unwrap();
                        let file = fs::File::options().write(true).open(&path).unwrap();
                        file.set_modified(modified).unwrap();
                    }
                    fs::remove_file(removed_path).unwrap();
                });
                let cancel = AtomicBool::new(false);
                let found = find_duplicates(&tree, &root.0, 0, &cancel).unwrap();
                assert_eq!(found.groups.len(), 1, "{size} {stage:?}");
                assert_eq!(found.groups[0].files, [first, second]);
                assert_eq!(found.changed, [changed, unmatched], "{size} {stage:?}");
                assert_eq!(found.skipped.other, 3, "{size} {stage:?}");
                assert!(found.states.get(stable).is_none());

                let retried = recheck_duplicates(&tree, &root.0, &found, &cancel).unwrap();
                assert_eq!(retried.groups[0].files, [first, second, unmatched]);
                assert!(retried.changed.is_empty());
                assert_eq!(retried.skipped.other, 3);
                // The accepted new content has no match, but later checks need its stamp.
                assert!(retried.states.get(changed).is_some());
            }
        }
    }

    #[test]
    fn hard_links_are_read_once_and_need_another_physical_file_to_match() {
        let root = TempRoot::new();
        let mut tree = tree();
        let size = 100_000;
        let source = add(&mut tree, 0, "source", Some(size));
        let alias = add(&mut tree, 0, "alias", Some(size));
        let path = |tree: &Tree, id| node_path(&root.0, &tree.nodes, id);
        fs::write(path(&tree, source), vec![1; size as usize]).unwrap();
        fs::hard_link(path(&tree, source), path(&tree, alias)).unwrap();
        let cancel = AtomicBool::new(false);
        let found = find_duplicates(&tree, &root.0, 0, &cancel).unwrap();
        assert!(found.groups.is_empty());
        assert!(found.states.0.is_empty(), "one physical file was hashed");

        let copy = add(&mut tree, 0, "copy", Some(size));
        let copy_alias = add(&mut tree, 0, "copy-alias", Some(size));
        fs::write(path(&tree, copy), vec![1; size as usize]).unwrap();
        fs::hard_link(path(&tree, copy), path(&tree, copy_alias)).unwrap();
        FULL_READS.set(0);
        let found = find_duplicates(&tree, &root.0, 0, &cancel).unwrap();
        assert_eq!(FULL_READS.get(), 2);
        assert_eq!(found.groups[0].files, [source, alias, copy, copy_alias]);
        assert_eq!(found.groups[0].copies, 2);

        // Writing through one name during the search invalidates every path of that file.
        let changed_path = path(&tree, copy_alias);
        at_stage(Stage::Hashed, move || {
            fs::write(changed_path, vec![2; 100_000]).unwrap()
        });
        let found = find_duplicates(&tree, &root.0, 0, &cancel).unwrap();
        assert!(found.groups.is_empty());
        assert_eq!(found.changed, [copy, copy_alias]);
        let retried = recheck_duplicates(&tree, &root.0, &found, &cancel).unwrap();
        assert!(retried.groups.is_empty());
        assert!(retried.changed.is_empty());
        assert_eq!(retried.skipped, DuplicateSkips::default());
    }

    #[test]
    fn recheck_reuses_full_hashes_of_large_files_and_keeps_the_previous_result() {
        let root = TempRoot::new();
        let mut tree = tree();
        let first = add(&mut tree, 0, "first", Some(100_000));
        let second = add(&mut tree, 0, "second", Some(100_000));
        let changed = add(&mut tree, 0, "changed", Some(5));
        add(&mut tree, 0, "missing", Some(5));
        for id in [first, second, changed] {
            fs::write(node_path(&root.0, &tree.nodes, id), vec![1; 100_000]).unwrap();
        }
        let cancel = AtomicBool::new(false);
        let initial = find_duplicates(&tree, &root.0, 0, &cancel).unwrap();
        assert_eq!(initial.groups[0].files, [first, second]);
        assert_eq!(initial.changed, [changed]);
        FULL_READS.set(0);
        let retried = recheck_duplicates(&tree, &root.0, &initial, &cancel).unwrap();
        assert_eq!(FULL_READS.get(), 1);
        assert_eq!(retried.groups[0].files, [first, second, changed]);
        assert_eq!(retried.groups[0].copies, 3);
        assert!(retried.allocated(changed).is_some());
        assert_eq!(initial.groups[0].files, [first, second]);
        assert!(Arc::ptr_eq(&initial.candidates, &retried.candidates));
    }

    #[test]
    fn replacement_without_a_scan_reference_is_skipped_instead_of_retried() {
        for stage in [Stage::Sampled, Stage::Hashed] {
            let root = TempRoot::new();
            let mut tree = tree();
            let ids =
                ["first", "second", "replaced"].map(|name| add(&mut tree, 0, name, Some(100_000)));
            for id in ids {
                fs::write(node_path(&root.0, &tree.nodes, id), vec![1; 100_000]).unwrap();
            }
            let path = node_path(&root.0, &tree.nodes, ids[2]);
            at_stage(stage, move || {
                fs::rename(&path, path.with_extension("old")).unwrap();
                fs::write(&path, vec![1; 100_000]).unwrap();
            });
            let found = find_duplicates(&tree, &root.0, 0, &AtomicBool::new(false)).unwrap();
            assert_eq!(found.groups[0].files, ids[..2], "{stage:?}");
            assert!(found.changed.is_empty(), "{stage:?}");
            assert_eq!(found.skipped.other, 1, "{stage:?}");
        }
    }

    #[test]
    fn recheck_stops_skipping_a_returned_file_that_matches_nothing() {
        let root = TempRoot::new();
        let mut tree = tree();
        let changed = add(&mut tree, 0, "changed", Some(2));
        let peer = add(&mut tree, 0, "peer", Some(2));
        let returned = add(&mut tree, 0, "returned", Some(2));
        let path = |id| node_path(&root.0, &tree.nodes, id);
        fs::write(path(changed), b"abc").unwrap();
        fs::write(path(peer), b"ab").unwrap();
        let cancel = AtomicBool::new(false);
        let initial = find_duplicates(&tree, &root.0, 0, &cancel).unwrap();
        assert_eq!(
            (initial.changed.as_slice(), initial.skipped.other),
            (&[changed][..], 1)
        );
        fs::write(path(returned), b"xy").unwrap();
        let retried = recheck_duplicates(&tree, &root.0, &initial, &cancel).unwrap();
        assert!(retried.groups.is_empty() && retried.changed.is_empty());
        assert_eq!(retried.skipped, DuplicateSkips::default());
    }

    #[test]
    fn recheck_reports_a_missing_peer_left_alone_at_the_changed_size() {
        let root = TempRoot::new();
        let mut tree = tree();
        let changed = add(&mut tree, 0, "changed", Some(3));
        let peer = add(&mut tree, 0, "peer", Some(3));
        fs::write(node_path(&root.0, &tree.nodes, changed), b"abcd").unwrap();
        fs::write(node_path(&root.0, &tree.nodes, peer), b"abc").unwrap();
        let cancel = AtomicBool::new(false);
        let initial = find_duplicates(&tree, &root.0, 0, &cancel).unwrap();
        assert_eq!(initial.changed, [changed]);
        assert_eq!(initial.skipped.other, 0);
        fs::remove_file(node_path(&root.0, &tree.nodes, peer)).unwrap();
        let retried = recheck_duplicates(&tree, &root.0, &initial, &cancel).unwrap();
        assert!(retried.changed.is_empty());
        assert_eq!(retried.skipped.other, 1);
    }

    #[test]
    fn cancelling_between_stages_stops_the_search() {
        for stage in [Stage::Sampled, Stage::Hashed] {
            let root = TempRoot::new();
            let mut tree = tree();
            for name in ["first", "second"] {
                let id = add(&mut tree, 0, name, Some(100_000));
                fs::write(node_path(&root.0, &tree.nodes, id), vec![1; 100_000]).unwrap();
            }
            let cancel = Arc::new(AtomicBool::new(false));
            let flag = Arc::clone(&cancel);
            at_stage(stage, move || flag.store(true, Ordering::Relaxed));
            assert_eq!(
                find_duplicates(&tree, &root.0, 0, &cancel).unwrap_err(),
                "Search cancelled"
            );
        }
    }

    #[test]
    fn state_updates_replace_earlier_states_and_stay_sorted() {
        let mut states = States::default();
        states.update(vec![
            (7, CandidateState::Unavailable(None)),
            (2, CandidateState::Unavailable(None)),
        ]);
        let changed = |size| {
            let root = TempRoot::new();
            let path = root.0.join("file");
            fs::write(&path, b"abc").unwrap();
            let stamp = Content::open(&path, None).unwrap().stamp;
            CandidateState::Changed { size, stamp }
        };
        states.update(vec![(7, changed(1)), (5, changed(2))]);
        assert!(states.0.iter().map(|&(id, _)| id).eq([2, 5, 7]));
        assert!(matches!(
            states.get(7),
            Some(CandidateState::Changed { size: 1, .. })
        ));
        assert!(states.get(3).is_none());
    }

    #[test]
    fn wof_files_are_counted_separately_and_excluded_from_duplicate_groups() {
        let root = TempRoot::new();
        let mut tree = tree();
        let ordinary = add(&mut tree, 0, "ordinary.bin", Some(3));
        let wof = add(&mut tree, 0, "wof.bin", Some(3));
        let unique_wof = add(&mut tree, 0, "unique-wof.bin", Some(5));
        tree.nodes[wof].wof = true;
        tree.nodes[unique_wof].wof = true;
        for id in [ordinary, wof] {
            fs::write(node_path(&root.0, &tree.nodes, id), b"abc").unwrap();
        }

        let DuplicateSearch {
            groups, skipped, ..
        } = find_duplicates(&tree, &root.0, 0, &AtomicBool::new(false)).unwrap();
        assert!(groups.is_empty());
        assert_eq!(skipped, DuplicateSkips { other: 0, wof: 2 });
    }

    #[test]
    fn system_sha256_matches_known_digest() {
        let provider = Sha256::new().unwrap();
        let hash = provider.start().unwrap();
        hash.update(b"a").unwrap();
        hash.update(b"bc").unwrap();
        assert_eq!(
            hash.finish().unwrap(),
            [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
                0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
                0xf2, 0x00, 0x15, 0xad,
            ]
        );
    }

    #[test]
    fn groups_keep_known_allocation_when_another_copy_is_unmeasured() {
        let cancel = AtomicBool::new(false);
        let group = duplicate_group(vec![(1, None, Some(0)), (2, None, None)], 0, &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(group.files, [1, 2]);
        assert_eq!(group.copies, 2);
        assert_eq!(group.allocated, Some(0));
        assert!(group.allocated_partial);
    }

    #[test]
    fn refuses_content_from_a_different_file_reference() {
        let root = TempRoot::new();
        let path = root.0.join("replacement.txt");
        std::fs::write(&path, b"data").unwrap();
        let error = Content::open(&path, Some((0, 1))).err().unwrap();
        assert_eq!(error.to_string(), "File identity changed since the scan");
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub(super) enum Stage {
        Sampled,
        Hashed,
    }

    type Hook = Option<(Stage, Box<dyn FnOnce()>)>;

    thread_local! {
        static HOOK: std::cell::RefCell<Hook> = const { std::cell::RefCell::new(None) };
        pub(super) static FULL_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    /// Runs an action once when the next search on this thread reaches a stage.
    fn at_stage(stage: Stage, action: impl FnOnce() + 'static) {
        HOOK.set(Some((stage, Box::new(action))));
    }

    pub(super) fn reached(stage: Stage) {
        let action = HOOK.with_borrow_mut(|hook| hook.take_if(|(expected, _)| *expected == stage));
        if let Some((_, action)) = action {
            action();
        }
    }

    fn tree() -> Tree {
        let mut tree = Tree {
            nodes: Vec::new(),
            serial: 0,
            errors: 0,
            skipped: 0,
        };
        add(&mut tree, 0, "root", None);
        tree
    }

    fn add(tree: &mut Tree, parent: usize, name: &str, logical: Option<u64>) -> usize {
        let id = tree.nodes.len();
        tree.nodes.push(Node::new(
            name.encode_utf16().collect(),
            (id != 0).then_some(parent),
            logical.is_none(),
            logical,
            None,
        ));
        if id != 0 {
            tree.nodes[parent].children.push(id);
        }
        id
    }

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let root =
                Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(".search-test-{stamp}-{id}"));
            fs::create_dir(&root).unwrap();
            Self(fs::canonicalize(root).unwrap())
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }
}
