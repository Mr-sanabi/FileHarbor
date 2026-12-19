//! Search files in an immutable scan snapshot.

mod windows;

use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::scan::{node_path, Tree};
use windows::{Content, ContentStamp, FileIdentity, Sha256};

const HASH_CHUNK_SIZE: usize = 1024 * 1024;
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
    candidates: Vec<usize>,
    snapshot_skips: DuplicateSkips,
    states: HashMap<usize, CandidateState>,
}

impl DuplicateSearch {
    pub fn allocated(&self, id: usize) -> Option<u64> {
        match self.states.get(&id) {
            Some(CandidateState::Hashed(stamp, _)) => stamp.allocated,
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum CandidateState {
    Ready(ContentStamp),
    Hashed(ContentStamp, Digest),
    Changed { size: u64, stamp: ContentStamp },
    Unavailable(Option<ContentStamp>),
}

#[derive(Default)]
struct RecheckScope {
    sizes: HashSet<u64>,
    published: HashSet<usize>,
    failed: HashSet<usize>,
}

pub fn find_duplicates(
    tree: &Tree,
    root: &Path,
    folder_id: usize,
    cancelled: &AtomicBool,
) -> Result<DuplicateSearch> {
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
        } else if node.logical.is_some() && !node.skipped && !node.link {
            candidates.push(id);
        } else {
            skipped.other += 1;
        }
    }
    complete_search(
        tree,
        root,
        candidates,
        skipped,
        HashMap::new(),
        None,
        cancelled,
    )
}

pub fn recheck_duplicates(
    tree: &Tree,
    root: &Path,
    previous: &DuplicateSearch,
    cancelled: &AtomicBool,
) -> Result<DuplicateSearch> {
    check_cancelled(cancelled)?;
    let mut states = previous.states.clone();
    let mut scope = RecheckScope::default();
    for group in &previous.groups {
        for &id in &group.files {
            check_cancelled(cancelled)?;
            scope.published.insert(id);
        }
    }
    for &id in &previous.changed {
        check_cancelled(cancelled)?;
        let CandidateState::Changed { size, stamp } = states[&id] else {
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
        states.insert(id, state);
    }

    complete_search(
        tree,
        root,
        previous.candidates.clone(),
        previous.snapshot_skips,
        states,
        Some(&scope),
        cancelled,
    )
}

fn complete_search(
    tree: &Tree,
    root: &Path,
    candidates: Vec<usize>,
    snapshot_skips: DuplicateSkips,
    mut states: HashMap<usize, CandidateState>,
    scope: Option<&RecheckScope>,
    cancelled: &AtomicBool,
) -> Result<DuplicateSearch> {
    let affected_size = |size: &u64| scope.is_none_or(|scope| scope.sizes.contains(size));
    let mut by_size = Buckets::default();
    for &id in &candidates {
        check_cancelled(cancelled)?;
        let snapshot_size = || tree.nodes[id].logical.expect("duplicate candidate size");
        let size = match states.get(&id) {
            Some(CandidateState::Hashed(stamp, _) | CandidateState::Ready(stamp)) => stamp.size,
            Some(CandidateState::Changed { .. }) => continue,
            Some(CandidateState::Unavailable(stamp)) => {
                let size = stamp.map_or_else(snapshot_size, |stamp| stamp.size);
                if !scope
                    .is_some_and(|scope| scope.sizes.contains(&size) && !scope.failed.contains(&id))
                {
                    continue;
                }
                size
            }
            None => snapshot_size(),
        };
        by_size.push(size, id);
    }

    let mut hasher = None;
    for (size, ids) in &by_size.entries {
        if ids.len() < 2 || !affected_size(size) {
            continue;
        }
        for &id in ids {
            check_cancelled(cancelled)?;
            let baseline = match states.get(&id) {
                Some(CandidateState::Hashed(..)) => continue,
                Some(CandidateState::Ready(stamp)) => Some(*stamp),
                Some(CandidateState::Unavailable(stamp)) => *stamp,
                _ => None,
            };
            let state = match open_candidate(tree, root, id) {
                Ok(content) => {
                    let stamp = content.stamp;
                    if baseline.is_some_and(|expected| stamp.identity != expected.identity) {
                        CandidateState::Unavailable(baseline)
                    } else if !baseline.map_or_else(
                        || stamp.matches_snapshot(*size, tree.nodes[id].modified()),
                        |expected| expected == stamp,
                    ) {
                        CandidateState::Changed { size: *size, stamp }
                    } else {
                        let (sha256, buffer) = match &mut hasher {
                            Some(hasher) => hasher,
                            slot => slot.insert((Sha256::new()?, vec![0; HASH_CHUNK_SIZE])),
                        };
                        digest_candidate(content, sha256, buffer, cancelled)?
                    }
                }
                Err(_) => CandidateState::Unavailable(baseline),
            };
            states.insert(id, state);
        }
    }

    // Check early results after the last content read. The pass never rereads a changed file.
    let mut groups = Vec::new();
    for (size, ids) in by_size.entries {
        check_cancelled(cancelled)?;
        let mut by_digest = Buckets::default();
        for id in ids {
            check_cancelled(cancelled)?;
            let Some(state) = states.get_mut(&id) else {
                continue;
            };
            if affected_size(&size) || scope.is_some_and(|scope| scope.published.contains(&id)) {
                if let CandidateState::Ready(stamp) | CandidateState::Hashed(stamp, _) = *state {
                    *state = match open_candidate(tree, root, id) {
                        Ok(content) if content.stamp == stamp => *state,
                        Ok(content) if content.stamp.identity == stamp.identity => {
                            CandidateState::Changed {
                                size,
                                stamp: content.stamp,
                            }
                        }
                        _ => CandidateState::Unavailable(Some(stamp)),
                    };
                }
            }
            if let CandidateState::Hashed(stamp, digest) = *state {
                by_digest.push(digest, (id, stamp.hardlink_identity(), stamp.allocated));
            }
        }
        for (_, matches) in by_digest.entries {
            check_cancelled(cancelled)?;
            if matches.len() > 1 {
                if let Some(group) = duplicate_group(matches, size, cancelled)? {
                    groups.push(group);
                }
            }
        }
    }

    let mut skipped = snapshot_skips;
    let mut changed = Vec::new();
    for &id in &candidates {
        check_cancelled(cancelled)?;
        match states.get(&id) {
            Some(CandidateState::Unavailable(_)) => skipped.other += 1,
            Some(CandidateState::Changed { .. }) => changed.push(id),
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
        assert!(!initial.states.contains_key(&unread_match));
        assert!(matches!(
            initial.states[&cached_match],
            CandidateState::Hashed(..)
        ));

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
            initial.allocated(cached_match)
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
