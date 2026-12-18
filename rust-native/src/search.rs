//! Search files in an immutable scan snapshot.

mod windows;

use std::collections::HashMap;
use std::hash::Hash;
use std::io::{self, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::scan::{node_path, Node, Tree};
use windows::{Content, FileIdentity, Sha256};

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

#[derive(Debug, Default, PartialEq, Eq)]
pub struct DuplicateSkips {
    pub other: usize,
    pub wof: usize,
}

pub fn find_duplicates(
    tree: &Tree,
    root: &Path,
    folder_id: usize,
    cancelled: &AtomicBool,
) -> Result<(Vec<DuplicateGroup>, DuplicateSkips)> {
    let folder = tree
        .nodes
        .get(folder_id)
        .filter(|node| node.directory && !node.skipped)
        .ok_or("Choose a scanned folder")?;
    let mut by_size = Buckets::default();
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
        } else if let Some(size) = node.logical.filter(|_| !node.skipped && !node.link) {
            by_size.push(size, id);
        } else {
            skipped.other += 1;
        }
    }
    check_cancelled(cancelled)?;
    if by_size.entries.iter().all(|(_, ids)| ids.len() < 2) {
        return Ok((Vec::new(), skipped));
    }

    let sha256 = Sha256::new()?;
    let mut buffer = vec![0; HASH_CHUNK_SIZE];
    let mut groups = Vec::new();
    for (size, ids) in by_size.entries {
        check_cancelled(cancelled)?;
        if ids.len() < 2 {
            continue;
        }
        let mut by_digest = Buckets::default();
        for id in ids {
            check_cancelled(cancelled)?;
            let path = node_path(root, &tree.nodes, id);
            match digest(
                &sha256,
                &path,
                &tree.nodes[id],
                size,
                (tree.nodes[id].reference != 0).then_some((tree.serial, tree.nodes[id].reference)),
                &mut buffer,
                cancelled,
            ) {
                Ok((digest, identity, allocated)) => {
                    by_digest.push(digest, (id, identity, allocated))
                }
                Err(DigestError::Unavailable) => skipped.other += 1,
                Err(DigestError::Search(error)) => return Err(error),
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
    groups.sort_by_key(|group| std::cmp::Reverse((group.allocated, group.size)));
    check_cancelled(cancelled)?;
    Ok((groups, skipped))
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

type Digest = ([u8; 32], Option<FileIdentity>, Option<u64>);

enum DigestError {
    Unavailable,
    Search(String),
}

impl From<io::Error> for DigestError {
    fn from(_: io::Error) -> Self {
        Self::Unavailable
    }
}

impl From<String> for DigestError {
    fn from(error: String) -> Self {
        Self::Search(error)
    }
}

fn digest(
    sha256: &Sha256,
    path: &Path,
    node: &Node,
    size: u64,
    snapshot: Option<(u64, u64)>,
    buffer: &mut [u8],
    cancelled: &AtomicBool,
) -> std::result::Result<Digest, DigestError> {
    let mut content = Content::open(path, size, node.modified(), snapshot)?;
    let hash = sha256.start()?;
    let mut total = 0;
    loop {
        check_cancelled(cancelled)?;
        let bytes = content.file.read(buffer)?;
        if bytes == 0 {
            break;
        }
        total += bytes as u64;
        if total > size {
            return Err(DigestError::Unavailable);
        }
        hash.update(&buffer[..bytes])?;
    }
    if total != size {
        return Err(DigestError::Unavailable);
    }
    content.verify_unchanged()?;
    Ok((hash.finish()?, content.identity, content.allocated))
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
        let (groups, skipped) = find_duplicates(&tree, &root.0, folder, &cancel).unwrap();
        let [group] = groups.as_slice() else {
            panic!("expected one group, got {groups:?}");
        };
        assert_eq!(group.files, [second, first]);
        assert_eq!(
            (group.copies, group.size, skipped.other, skipped.wof),
            (2, 3, 3, 0)
        );
        assert!(!group.allocated_partial);
        let (groups, _) = find_duplicates(&tree, &root.0, 0, &cancel).unwrap();
        assert_eq!(groups[0].copies, 3);
        assert!(find_duplicates(&tree, &root.0, first, &cancel).is_err());
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(
            find_duplicates(&tree, &root.0, folder, &cancel).unwrap_err(),
            "Search cancelled"
        );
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
        let (groups, skipped) = find_duplicates(&tree, &root.0, level3, &cancel).unwrap();
        assert!(groups.is_empty());
        assert_eq!(skipped, DuplicateSkips::default());

        let copy = add(&mut tree, level3, "copy.bin", Some(8192));
        let copy_path = node_path(&root.0, &tree.nodes, copy);
        fs::copy(&source_path, &copy_path).unwrap();
        let expected = Content::open(&source_path, 8192, None, None)
            .unwrap()
            .allocated
            .unwrap()
            + Content::open(&copy_path, 8192, None, None)
                .unwrap()
                .allocated
                .unwrap();
        let (groups, _) = find_duplicates(&tree, &root.0, level3, &cancel).unwrap();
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

        let (groups, skipped) =
            find_duplicates(&tree, &root.0, 0, &AtomicBool::new(false)).unwrap();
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
        let error = Content::open(&path, 4, None, Some((0, 1))).err().unwrap();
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
