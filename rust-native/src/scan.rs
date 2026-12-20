//! Read-only NTFS record scanning for a local Windows drive.

mod record;
mod volume;

use std::collections::{hash_map::RandomState, HashMap, HashSet};
use std::ffi::OsString;
use std::hash::BuildHasher;
use std::num::{NonZeroI64, NonZeroUsize};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use record::{Name, Record, DATA_COMPRESSED, DATA_SPARSE};
use volume::{
    available_memory, case_equal, invariant_lowercase, path_reference, verify_scan_root, Volume,
};

type Result<T> = std::result::Result<T, String>;
const INDEX_MASK: u64 = (1 << 48) - 1;
const RESERVED: u64 = 24;
const ROOT_RECORD: u64 = 5;
const REPARSE: u32 = 0x400;
// Bit 0x40000 identifies extended attributes on disk.
const BLOCKED: u32 = REPARSE | 0x1000 | 0x400000;
const WOF: u32 = 0x80000017;
// Every sync provider uses one of the 16 cloud tags, 0x9000001A to 0x9000F01A.
const CLOUD: u32 = 0x9000001a;
// Synthetic whole-volume scans peak at 345-402 heap bytes per used record, including the
// index, the tree and its names. The estimate leaves room for longer names and hard links.
const BYTES_PER_RECORD: u64 = 512;
// Scans of this size are allowed even when little memory is free.
const MIN_RECORD_LIMIT: usize = 2_000_000;
type Metrics = (u64, u64, Option<i64>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reader {
    Raw,
    Ioctl,
}

#[derive(Debug)]
pub struct Tree {
    pub nodes: Vec<Node>,
    pub serial: u64,
    pub errors: usize,
    pub skipped: usize,
}

#[derive(Debug)]
pub struct Node {
    pub name: Vec<u16>,
    parent: Option<NonZeroUsize>,
    pub children: Vec<usize>,
    pub directory: bool,
    pub logical: Option<u64>,
    pub allocated: Option<u64>,
    pub partial: bool,
    pub allocated_partial: bool,
    pub files: u64,
    pub folders: u64,
    pub hardlink_alias: bool,
    pub link: bool,
    pub skipped: bool,
    pub wof: bool,
    modified: Option<NonZeroI64>,
    pub reference: u64,
}

pub fn scan(path: &Path, reader: Reader, cancelled: &AtomicBool) -> Result<Tree> {
    scan_impl(path, reader, cancelled, None)
}

pub fn normalize_root(path: &Path) -> Result<PathBuf> {
    local_path(path).map(|(_, path, _)| path)
}

#[derive(Default)]
pub struct ScanStages {
    pub mft_read: Duration,
    pub parse: Duration,
    pub tree: Duration,
    pub aggregation: Duration,
}

pub fn scan_measured(
    path: &Path,
    reader: Reader,
    cancelled: &AtomicBool,
) -> Result<(Tree, ScanStages)> {
    let mut stages = ScanStages::default();
    let tree = scan_impl(path, reader, cancelled, Some(&mut stages))?;
    Ok((tree, stages))
}

fn scan_impl(
    path: &Path,
    reader: Reader,
    cancelled: &AtomicBool,
    mut stages: Option<&mut ScanStages>,
) -> Result<Tree> {
    check_cancelled(cancelled)?;
    let (drive, path, components) = local_path(path)?;
    let mut read_time = stages.as_mut().map(|stages| &mut stages.mft_read);
    let parse_start = read_time.is_some().then(Instant::now);
    let (volume, geometry) = measure_read(&mut read_time, || {
        let volume = Volume::open(drive)?;
        let geometry = volume.geometry()?;
        Ok::<_, String>((volume, geometry))
    })?;
    let mut index = Index::default();
    let limit = record_limit(available_memory());
    let complete = volume.records(
        &geometry,
        reader,
        cancelled,
        read_time,
        |ordinal, record| index.accept(ordinal, record, limit),
    )?;
    index.lost += usize::from(!complete);
    index.resolve_extensions(cancelled)?;
    let (selected, expected_path) = index.resolve_root(&components, cancelled)?;
    if !components.is_empty() {
        verify_scan_root(&path, &expected_path, geometry.serial, selected)?;
    }
    for siblings in index.children.values_mut() {
        check_cancelled(cancelled)?;
        siblings.by_hash = HashMap::new();
    }
    let tree_start = parse_start.map(|start| {
        let now = Instant::now();
        let stages = stages.as_mut().expect("stage timings are enabled");
        // Reading interleaves with decoding and indexing. Subtract the timed read spans.
        stages.parse = (now - start).saturating_sub(stages.mft_read);
        now
    });
    let name = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .encode_wide()
        .collect();
    let (mut tree, mut state) =
        index.tree(&path, name, selected, geometry.serial, &volume, cancelled)?;
    let aggregation_start = tree_start.map(|start| {
        let now = Instant::now();
        stages.as_mut().expect("stage timings are enabled").tree = now - start;
        now
    });
    state.deduplicate(&path, &mut tree, cancelled)?;
    state.aggregate(&mut tree, cancelled)?;
    check_cancelled(cancelled)?;
    if !components.is_empty() {
        verify_scan_root(&path, &expected_path, geometry.serial, selected)?;
    }
    if let (Some(stages), Some(start)) = (stages, aggregation_start) {
        stages.aggregation = start.elapsed();
    }
    check_cancelled(cancelled)?;
    Ok(tree)
}

fn measure_read<T>(time: &mut Option<&mut Duration>, read: impl FnOnce() -> T) -> T {
    if let Some(time) = time.as_deref_mut() {
        let start = Instant::now();
        let result = read();
        *time += start.elapsed();
        result
    } else {
        read()
    }
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<()> {
    if cancelled.load(Ordering::Relaxed) {
        return Err("NTFS scan cancelled".into());
    }
    Ok(())
}

// Leave a quarter of the free memory to the window, searches and other programs.
fn record_limit(available: Option<u64>) -> usize {
    let affordable = available.unwrap_or(0) / 4 * 3 / BYTES_PER_RECORD;
    usize::try_from(affordable)
        .unwrap_or(usize::MAX)
        .max(MIN_RECORD_LIMIT)
}

fn timestamp(ticks: u64) -> Option<i64> {
    (ticks != 0).then(|| (ticks / 10_000) as i64 - 11_644_473_600_000)
}

fn local_path(path: &Path) -> Result<(char, PathBuf, Vec<Vec<u16>>)> {
    let mut parts = path.components();
    let drive = match parts.next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(letter) => char::from(letter),
            _ => return Err("MFT requires an absolute local-drive path".into()),
        },
        _ => return Err("MFT requires an absolute local-drive path".into()),
    };
    if parts.next() != Some(Component::RootDir) {
        return Err("MFT requires an absolute local-drive path".into());
    }
    let mut components = Vec::new();
    for component in parts {
        match component {
            Component::Normal(name) => {
                let name: Vec<_> = name.encode_wide().collect();
                if !valid_component(&name) {
                    return Err("Invalid component in NTFS path".into());
                }
                components.push(name);
            }
            Component::ParentDir => {
                components.pop();
            }
            Component::CurDir => {}
            _ => return Err("Invalid component in NTFS path".into()),
        }
    }
    let mut normalized = PathBuf::from(format!("{drive}:\\"));
    for component in &components {
        normalized.push(OsString::from_wide(component));
    }
    Ok((drive, normalized, components))
}

fn valid_component(name: &[u16]) -> bool {
    !name.is_empty()
        && name != [46]
        && name != [46, 46]
        && name.iter().all(|unit| !matches!(unit, 0 | 47 | 58 | 92))
}

struct ChildEntry {
    name: Box<[u16]>,
    reference: u64,
    previous_with_hash: Option<NonZeroUsize>,
}

#[derive(Default)]
struct Siblings {
    by_hash: HashMap<u64, usize>,
    entries: Vec<ChildEntry>,
    conflicts: HashMap<usize, Vec<u64>>,
}

impl Siblings {
    fn find(&self, hash: u64, name: &[u16]) -> Option<usize> {
        let mut next = self.by_hash.get(&hash).copied();
        while let Some(index) = next {
            let entry = &self.entries[index];
            if entry.name.as_ref() == name {
                return Some(index);
            }
            next = entry.previous_with_hash.map(|position| position.get() - 1);
        }
        None
    }

    fn insert(&mut self, hash: u64, name: Vec<u16>, reference: u64) {
        if let Some(index) = self.find(hash, &name) {
            if self.entries[index].reference != reference {
                let alternatives = self.conflicts.entry(index).or_default();
                if !alternatives.contains(&reference) {
                    alternatives.push(reference);
                }
            }
        } else {
            let previous = self.by_hash.insert(hash, self.entries.len());
            self.entries.push(ChildEntry {
                name: name.into_boxed_slice(),
                reference,
                previous_with_hash: previous.and_then(|index| NonZeroUsize::new(index + 1)),
            });
        }
    }
}

// Most MFT entries have no attribute list. Keep their tree metadata inline
// and store the presence bits without reserving any size or timestamp value.
struct IndexedRecord {
    logical: u64,
    allocated: u64,
    modified: i64,
    attributes: u32,
    reparse_tag: u32,
    links: u16,
    data_flags: u16,
    flags: u8,
}

impl IndexedRecord {
    const DIRECTORY: u8 = 1 << 0;
    const RESIDENT: u8 = 1 << 1;
    const HAS_LIST: u8 = 1 << 2;
    const LOGICAL: u8 = 1 << 3;
    const ALLOCATED: u8 = 1 << 4;
    const MODIFIED: u8 = 1 << 5;
    const ATTRIBUTES: u8 = 1 << 6;
    const REPARSE: u8 = 1 << 7;

    fn new(record: &Record) -> Self {
        let flags = (u8::from(record.directory) * Self::DIRECTORY)
            | (u8::from(record.resident) * Self::RESIDENT)
            | (u8::from(record.has_list) * Self::HAS_LIST)
            | (u8::from(record.logical.is_some()) * Self::LOGICAL)
            | (u8::from(record.allocated.is_some()) * Self::ALLOCATED)
            | (u8::from(record.modified.is_some()) * Self::MODIFIED)
            | (u8::from(record.attributes.is_some()) * Self::ATTRIBUTES)
            | (u8::from(record.reparse_tag.is_some()) * Self::REPARSE);
        Self {
            logical: record.logical.unwrap_or_default(),
            allocated: record.allocated.unwrap_or_default(),
            modified: record.modified.unwrap_or_default(),
            attributes: record.attributes.unwrap_or_default(),
            reparse_tag: record.reparse_tag.unwrap_or_default(),
            links: file_link_count(record),
            data_flags: record.data_flags,
            flags,
        }
    }

    fn has(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }

    fn logical(&self) -> Option<u64> {
        self.has(Self::LOGICAL).then_some(self.logical)
    }

    fn allocated(&self) -> Option<u64> {
        self.has(Self::ALLOCATED).then_some(self.allocated)
    }

    fn modified(&self) -> Option<i64> {
        self.has(Self::MODIFIED).then_some(self.modified)
    }

    fn attributes(&self) -> Option<u32> {
        self.has(Self::ATTRIBUTES).then_some(self.attributes)
    }

    fn reparse_tag(&self) -> Option<u32> {
        self.has(Self::REPARSE).then_some(self.reparse_tag)
    }

    fn merge_reparse(&mut self, tag: u32) {
        self.reparse_tag = match self.reparse_tag() {
            Some(previous) if previous != tag => 0,
            _ => tag,
        };
        self.flags |= Self::REPARSE;
    }

    // A file with an attribute list keeps the sizes in only one of its records.
    fn merge_sizes(&mut self, extension: &Record) {
        let Some(logical) = extension.logical else {
            return;
        };
        let sizes = Self::RESIDENT | Self::LOGICAL | Self::ALLOCATED;
        if self.has(Self::LOGICAL) {
            // The records disagree, so Windows has to supply the sizes.
            self.flags &= !sizes;
            return;
        }
        self.logical = logical;
        self.allocated = extension.allocated.unwrap_or_default();
        self.data_flags = extension.data_flags;
        self.flags |= (u8::from(extension.resident) * Self::RESIDENT)
            | Self::LOGICAL
            | (u8::from(extension.allocated.is_some()) * Self::ALLOCATED);
    }
}

#[derive(Default)]
struct Index {
    root: u64,
    records: HashMap<u64, IndexedRecord>,
    attribute_lists: HashMap<u64, Vec<u64>>,
    extensions: HashMap<u64, Record>,
    children: HashMap<u64, Siblings>,
    name_hasher: RandomState,
    // Records or names whose place in the tree is unknown.
    lost: usize,
}

impl Index {
    fn accept(&mut self, ordinal: u64, record: Option<Record>, limit: usize) -> Result<()> {
        let Some(record) = record else {
            self.lose_record(ordinal);
            return Ok(());
        };
        // Fail with a message before an allocation failure can end the process.
        if self.records.len() + self.extensions.len() >= limit {
            return Err(format!(
                "Not enough free memory to scan this volume. It has more than {limit} used MFT records. Close other programs and scan again."
            ));
        }
        self.insert(ordinal, record);
        Ok(())
    }

    fn lose_record(&mut self, reference: u64) {
        // Reserved records never appear in the tree. A missing root still fails the scan.
        if reference & INDEX_MASK >= RESERVED {
            self.lost += 1;
        }
    }

    fn insert(&mut self, ordinal: u64, record: Record) {
        let reference = (u64::from(record.sequence) << 48) | ordinal;
        if record.base != 0 {
            self.extensions.insert(reference, record);
            return;
        }
        if ordinal == ROOT_RECORD && record.directory {
            self.root = reference;
        }
        let indexed = IndexedRecord::new(&record);
        if let Some(targets) = record.extensions {
            self.attribute_lists.insert(reference, targets);
        }
        if ordinal >= RESERVED {
            self.lost += register_names(
                &mut self.children,
                &self.name_hasher,
                reference,
                record.names,
            );
        }
        self.records.insert(reference, indexed);
    }

    fn resolve_extensions(&mut self, cancelled: &AtomicBool) -> Result<()> {
        if self.root == 0 {
            return Err("MFT volume root is missing".into());
        }
        // The volume stays live while it is read, so a record and its extensions can disagree.
        // Skip the mismatch and report that a name may be missing from the tree.
        for (&reference, record) in &mut self.extensions {
            check_cancelled(cancelled)?;
            let in_tree = record.base & INDEX_MASK >= RESERVED;
            let Some(base) = self
                .records
                .get_mut(&record.base)
                .filter(|base| base.has(IndexedRecord::HAS_LIST))
            else {
                self.lost += usize::from(in_tree);
                continue;
            };
            if self
                .attribute_lists
                .get(&record.base)
                .is_some_and(|targets| !targets.contains(&reference))
            {
                self.lost += usize::from(in_tree);
                continue;
            }
            if let Some(tag) = record.reparse_tag {
                base.merge_reparse(tag);
            }
            base.merge_sizes(record);
            if in_tree {
                let names = std::mem::take(&mut record.names);
                self.lost +=
                    register_names(&mut self.children, &self.name_hasher, record.base, names);
            }
        }
        for (&reference, targets) in &self.attribute_lists {
            check_cancelled(cancelled)?;
            for &target in targets {
                if target != reference
                    && !self
                        .extensions
                        .get(&target)
                        .is_some_and(|item| item.base == reference)
                {
                    self.lost += usize::from(reference & INDEX_MASK >= RESERVED);
                }
            }
        }
        self.attribute_lists = HashMap::new();
        self.extensions = HashMap::new();
        Ok(())
    }

    fn resolve_root(
        &self,
        components: &[Vec<u16>],
        cancelled: &AtomicBool,
    ) -> Result<(u64, PathBuf)> {
        let mut selected = self.root;
        let mut expected_path = PathBuf::from(r"\");
        for component in components {
            check_cancelled(cancelled)?;
            let siblings = self
                .children
                .get(&selected)
                .ok_or("Selected directory is absent in MFT")?;
            let index = if let Some(exact) =
                siblings.find(self.name_hasher.hash_one(component.as_slice()), component)
            {
                exact
            } else {
                let mut matches = siblings
                    .entries
                    .iter()
                    .enumerate()
                    .filter(|(_, entry)| case_equal(&entry.name, component));
                let (index, _) = matches
                    .next()
                    .ok_or("Selected directory is absent in MFT")?;
                if matches.next().is_some() {
                    return Err("Selected directory is ambiguous in MFT".into());
                }
                index
            };
            if siblings.conflicts.contains_key(&index) {
                return Err("Selected directory has conflicting MFT references".into());
            }
            let entry = &siblings.entries[index];
            selected = entry.reference;
            if !traversable(&self.records[&selected]) {
                return Err(
                    "Selected path includes an unverified directory or reparse point".into(),
                );
            }
            expected_path.push(OsString::from_wide(&entry.name));
        }
        if !traversable(&self.records[&selected]) {
            return Err("MFT scan root is not a traversable directory".into());
        }
        Ok((selected, expected_path))
    }

    fn tree(
        mut self,
        path: &Path,
        name: Vec<u16>,
        selected: u64,
        serial: u64,
        volume: &Volume,
        cancelled: &AtomicBool,
    ) -> Result<(Tree, BuildState)> {
        let mut tree = Tree {
            nodes: Vec::new(),
            serial,
            errors: 0,
            skipped: 0,
        };
        if selected == self.root {
            let mut estimate = 1usize;
            for siblings in self.children.values() {
                check_cancelled(cancelled)?;
                estimate = estimate.saturating_add(siblings.entries.len());
            }
            // Avoid copying the large node array as a whole-volume tree grows.
            // A failed reserve can still fall back to growing with reachable entries.
            let _ = tree.nodes.try_reserve_exact(estimate);
        }
        let mut state = BuildState::default();
        let mut root = Node::new(name, None, true, Some(0), Some(0));
        root.reference = selected;
        root.set_modified(
            self.records
                .get(&selected)
                .and_then(IndexedRecord::modified),
        );
        state.add(&mut tree, root, false);
        let mut pending = vec![(0, selected)];
        let mut seen = HashSet::from([selected]);
        let mut detached = HashSet::new();
        for &parent in self.children.keys() {
            check_cancelled(cancelled)?;
            if !self
                .records
                .get(&parent)
                .is_some_and(|record| record.has(IndexedRecord::DIRECTORY))
            {
                detached.insert(parent & INDEX_MASK);
            }
        }
        while let Some((id, parent)) = pending.pop() {
            check_cancelled(cancelled)?;
            if (parent == self.root && !detached.is_empty())
                || (selected != self.root && detached.contains(&(parent & INDEX_MASK)))
            {
                state.failed(&mut tree, id);
            }
            let Some(siblings) = self.children.remove(&parent) else {
                continue;
            };
            for (index, entry) in siblings.entries.into_iter().enumerate() {
                check_cancelled(cancelled)?;
                let reference = if let Some(alternatives) = siblings.conflicts.get(&index) {
                    let mut candidate = node_path(path, &tree.nodes, id);
                    candidate.push(OsString::from_wide(&entry.name));
                    match path_reference(&candidate, serial) {
                        Ok(found) if found == entry.reference || alternatives.contains(&found) => {
                            found
                        }
                        _ => {
                            state.failed(&mut tree, id);
                            continue;
                        }
                    }
                } else {
                    entry.reference
                };
                let record = &self.records[&reference];
                let entry = state.entry(volume, record, reference, entry.name.into_vec(), id);
                let index = tree.nodes.len();
                if entry.node.directory && !entry.skipped {
                    if !seen.insert(reference) {
                        state.failed(&mut tree, id);
                        continue;
                    }
                    pending.push((index, reference));
                }
                tree.errors += usize::from(entry.error);
                tree.skipped += usize::from(entry.skipped);
                if entry.hardlink {
                    state.hardlinks.entry(reference).or_default().push(index);
                }
                state.add(&mut tree, entry.node, entry.error || entry.skipped);
            }
        }
        if self.lost != 0 {
            state.failed(&mut tree, 0);
            tree.errors += self.lost - 1;
        }
        Ok((tree, state))
    }
}

// Return how many names could not be placed in the tree.
fn register_names(
    children: &mut HashMap<u64, Siblings>,
    hasher: &RandomState,
    reference: u64,
    names: Vec<Name>,
) -> usize {
    let mut invalid = 0;
    for name in names.into_iter().filter(|name| name.namespace != 2) {
        if !valid_component(&name.text) {
            invalid += 1;
            continue;
        }
        let hash = hasher.hash_one(name.text.as_slice());
        children
            .entry(name.parent)
            .or_default()
            .insert(hash, name.text, reference);
    }
    invalid
}

fn traversable(record: &IndexedRecord) -> bool {
    record.has(IndexedRecord::DIRECTORY)
        && match record.reparse_tag() {
            Some(tag) => is_cloud(tag),
            None => record
                .attributes()
                .is_some_and(|flags| flags & BLOCKED == 0),
        }
}

fn is_cloud(tag: u32) -> bool {
    tag & !0xf000 == CLOUD
}

// The size on disk covers only the part of a cloud file that is stored locally.
fn cloud_metrics(record: &IndexedRecord) -> Option<Metrics> {
    let logical = record.logical()?;
    let resident = record.has(IndexedRecord::RESIDENT);
    let allocated = record
        .allocated()
        .or_else(|| resident.then_some((logical + 7) & !7))?;
    Some((logical, allocated, record.modified()))
}

fn parsed_metrics(record: &IndexedRecord) -> Option<Metrics> {
    let attributes = record.attributes()?;
    let logical = record.logical()?;
    let mut expected = 0;
    if attributes & 0x800 != 0 {
        expected |= DATA_COMPRESSED;
    }
    if attributes & 0x200 != 0 {
        expected |= DATA_SPARSE;
    }
    let resident = record.has(IndexedRecord::RESIDENT);
    let allocated = if expected == 0 && record.data_flags == 0 {
        record
            .allocated()
            .or_else(|| resident.then_some((logical + 7) & !7))?
    } else if resident && expected == DATA_COMPRESSED && expected == record.data_flags {
        logical
    } else {
        return None;
    };
    Some((logical, allocated, record.modified()))
}

impl Node {
    pub(crate) fn new(
        name: Vec<u16>,
        parent: Option<usize>,
        directory: bool,
        logical: Option<u64>,
        allocated: Option<u64>,
    ) -> Self {
        Self {
            name,
            parent: parent.and_then(|index| NonZeroUsize::new(index + 1)),
            children: Vec::new(),
            directory,
            logical,
            allocated,
            partial: logical.is_none(),
            allocated_partial: allocated.is_none(),
            files: u64::from(!directory),
            folders: 0,
            hardlink_alias: false,
            link: false,
            skipped: false,
            wof: false,
            modified: None,
            reference: 0,
        }
    }

    pub fn parent(&self) -> Option<usize> {
        self.parent.map(|index| index.get() - 1)
    }

    // Keep an absent timestamp in the same word as present NTFS timestamps.
    // Encoded values are milliseconds since the Windows epoch, plus one.
    pub(crate) fn set_modified(&mut self, time: Option<i64>) {
        self.modified = time.and_then(|time| NonZeroI64::new(time + 11_644_473_600_001));
    }

    pub fn modified(&self) -> Option<i64> {
        self.modified.map(|time| time.get() - 11_644_473_600_001)
    }
}

struct Entry {
    node: Node,
    hardlink: bool,
    skipped: bool,
    error: bool,
}

#[derive(Default)]
struct BuildState {
    // A branch can retain an allocation total when at least one file was measured.
    measured: Vec<bool>,
    missing: Vec<bool>,
    incomplete: Vec<bool>,
    hardlinks: HashMap<u64, Vec<usize>>,
    metric_cache: HashMap<u64, Metrics>,
}

impl BuildState {
    fn add(&mut self, tree: &mut Tree, node: Node, incomplete: bool) {
        let index = tree.nodes.len();
        if let Some(parent) = node.parent() {
            tree.nodes[parent].children.push(index);
        }
        self.measured
            .push(!node.directory && node.allocated.is_some());
        self.missing.push(node.allocated.is_none());
        self.incomplete.push(incomplete);
        tree.nodes.push(node);
    }

    fn failed(&mut self, tree: &mut Tree, id: usize) {
        tree.errors += 1;
        tree.nodes[id].partial = true;
        self.missing[id] = true;
        self.incomplete[id] = true;
    }

    fn entry(
        &mut self,
        volume: &Volume,
        record: &IndexedRecord,
        reference: u64,
        name: Vec<u16>,
        parent: usize,
    ) -> Entry {
        let attributes = record.attributes();
        let flags = attributes.unwrap_or(0);
        let reparse_tag = record.reparse_tag();
        let directory = record.has(IndexedRecord::DIRECTORY);
        let link = reparse_tag.is_some() || flags & REPARSE != 0;
        // A cloud entry is an ordinary one that can have no local data yet.
        let cloud = reparse_tag.is_some_and(is_cloud);
        let blocked = !cloud && (link || flags & BLOCKED != 0);
        let wof_file = !directory && reparse_tag == Some(WOF);
        let wof = wof_file && flags & (BLOCKED & !REPARSE) == 0;
        let mut hardlink = false;
        let mut error = false;
        let mut skipped = false;
        let mut modified = record.modified();
        let (logical, allocated) = if directory {
            error = attributes.is_none() && !blocked;
            skipped = error || blocked;
            (Some(0), (!skipped).then_some(0))
        } else if blocked && !wof {
            skipped = true;
            (record.logical(), None)
        } else {
            hardlink = record.links > 1;
            let metrics = if cloud {
                cloud_metrics(record).map_or_else(|| volume.metrics(reference, true), Ok)
            } else if wof {
                volume.metrics(reference, false)
            } else {
                self.metrics(volume, record, reference, hardlink)
            };
            match metrics {
                Ok((logical, allocated, timestamp)) => {
                    modified = timestamp;
                    (Some(logical), Some(allocated))
                }
                Err(_) if wof => {
                    error = true;
                    skipped = true;
                    hardlink = false;
                    (None, None)
                }
                Err(_) => {
                    error = true;
                    (record.logical(), None)
                }
            }
        };
        let mut node = Node::new(name, Some(parent), directory, logical, allocated);
        node.reference = reference;
        // A successfully measured WOF file has the same link flag as an ordinary entry.
        // A content search must not read a cloud file that would have to be downloaded.
        node.link = if cloud {
            !directory && flags & (BLOCKED & !REPARSE) != 0
        } else {
            link && (!wof || skipped)
        };
        node.skipped = skipped;
        node.wof = wof_file;
        node.set_modified(modified);
        node.partial |= error || skipped;
        node.allocated_partial |= error || skipped;
        Entry {
            node,
            hardlink,
            skipped,
            error,
        }
    }

    fn metrics(
        &mut self,
        volume: &Volume,
        record: &IndexedRecord,
        reference: u64,
        hardlink: bool,
    ) -> Result<Metrics> {
        if let Some(parsed) = parsed_metrics(record) {
            return Ok(parsed);
        }
        if hardlink {
            if let Some(metrics) = self.metric_cache.get(&reference) {
                return Ok(*metrics);
            }
        }
        let (logical, allocated, modified) = volume.metrics(reference, false)?;
        let metrics = (logical, allocated, record.modified().or(modified));
        if hardlink {
            self.metric_cache.insert(reference, metrics);
        }
        Ok(metrics)
    }

    fn deduplicate(&mut self, path: &Path, tree: &mut Tree, cancelled: &AtomicBool) -> Result<()> {
        for group in self.hardlinks.values().filter(|group| group.len() > 1) {
            check_cancelled(cancelled)?;
            let mut ordered = Vec::with_capacity(group.len());
            for &id in group {
                let exact: Vec<_> = node_path(path, &tree.nodes, id)
                    .as_os_str()
                    .encode_wide()
                    .collect();
                let lower = invariant_lowercase(&exact)?;
                ordered.push((code_points(&lower), code_points(&exact), id));
            }
            ordered.sort_unstable();
            let allocation = ordered
                .iter()
                .find_map(|&(_, _, id)| tree.nodes[id].allocated);
            for (_, _, id) in &ordered[1..] {
                let node = &mut tree.nodes[*id];
                node.hardlink_alias = true;
                node.allocated = allocation.map(|_| 0);
                self.missing[*id] = false;
                self.measured[*id] = false;
            }
            let owner = ordered[0].2;
            let node = &mut tree.nodes[owner];
            node.allocated = allocation;
            self.missing[owner] = allocation.is_none();
            self.measured[owner] = allocation.is_some();
        }
        Ok(())
    }

    fn aggregate(&mut self, tree: &mut Tree, cancelled: &AtomicBool) -> Result<()> {
        for id in (1..tree.nodes.len()).rev() {
            check_cancelled(cancelled)?;
            let (ancestors, descendants) = tree.nodes.split_at_mut(id);
            let child = &descendants[0];
            let parent_id = child.parent().unwrap();
            let parent = &mut ancestors[parent_id];
            parent.logical = Some(sum(parent.logical, child.logical)?);
            parent.allocated = Some(sum(parent.allocated, child.allocated)?);
            parent.files += child.files;
            parent.folders += child.folders + u64::from(child.directory);
            parent.partial |= child.partial;
            self.measured[parent_id] |= self.measured[id];
            self.missing[parent_id] |= self.missing[id];
            self.incomplete[parent_id] |= self.incomplete[id];
        }
        for (id, node) in tree.nodes.iter_mut().enumerate() {
            if node.directory && self.missing[id] && !self.measured[id] {
                node.allocated = None;
            }
            let unknown_alias = node.hardlink_alias && node.allocated.is_none();
            node.allocated_partial = self.incomplete[id] || self.missing[id] || unknown_alias;
        }
        Ok(())
    }
}

fn file_link_count(record: &Record) -> u16 {
    let mut links = record.links;
    if links > 1 && !record.has_list && usize::from(links) == record.names.len() {
        links -= record
            .names
            .iter()
            .filter(|name| name.namespace == 2)
            .count() as u16;
    }
    links
}

pub(crate) fn node_path(root: &Path, nodes: &[Node], mut id: usize) -> PathBuf {
    let mut components = Vec::new();
    while let Some(parent) = nodes[id].parent() {
        components.push(&nodes[id].name);
        id = parent;
    }
    let mut path = root.to_path_buf();
    for name in components.into_iter().rev() {
        path.push(OsString::from_wide(name));
    }
    path
}

fn code_points(units: &[u16]) -> Vec<u32> {
    // Python compares by code point and allows unpaired surrogate values in strings.
    char::decode_utf16(units.iter().copied())
        .map(|unit| match unit {
            Ok(character) => u32::from(character),
            Err(error) => u32::from(error.unpaired_surrogate()),
        })
        .collect()
}

fn sum(first: Option<u64>, second: Option<u64>) -> Result<u64> {
    first
        .unwrap_or(0)
        .checked_add(second.unwrap_or(0))
        .ok_or_else(|| "NTFS size total exceeds 64-bit range".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_and_resident_compressed_metrics_use_ntfs_accounting() {
        let mut record = Record {
            attributes: Some(0),
            resident: true,
            logical: Some(17),
            ..Record::default()
        };
        assert_eq!(
            parsed_metrics(&IndexedRecord::new(&record)),
            Some((17, 24, None))
        );
        record.attributes = Some(0x800);
        record.data_flags = DATA_COMPRESSED;
        assert_eq!(
            parsed_metrics(&IndexedRecord::new(&record)),
            Some((17, 17, None))
        );
        record.resident = false;
        record.allocated = Some(4096);
        assert_eq!(parsed_metrics(&IndexedRecord::new(&record)), None);
        record.attributes = Some(0x200);
        record.data_flags = DATA_SPARSE;
        assert_eq!(parsed_metrics(&IndexedRecord::new(&record)), None);
        record.attributes = Some(0);
        record.data_flags = 0;
        assert_eq!(
            parsed_metrics(&IndexedRecord::new(&record)),
            Some((17, 4096, None))
        );
    }

    #[test]
    fn indexed_record_distinguishes_absence_from_present_boundary_values() {
        let missing = IndexedRecord::new(&Record::default());
        assert_eq!(missing.logical(), None);
        assert_eq!(missing.allocated(), None);
        assert_eq!(missing.modified(), None);
        assert_eq!(missing.attributes(), None);
        assert_eq!(missing.reparse_tag(), None);

        let mut present = IndexedRecord::new(&Record {
            logical: Some(u64::MAX),
            allocated: Some(0),
            modified: Some(i64::MIN),
            attributes: Some(0),
            reparse_tag: Some(WOF),
            ..Record::default()
        });
        assert_eq!(present.logical(), Some(u64::MAX));
        assert_eq!(present.allocated(), Some(0));
        assert_eq!(present.modified(), Some(i64::MIN));
        assert_eq!(present.attributes(), Some(0));
        assert_eq!(present.reparse_tag(), Some(WOF));
        present.merge_reparse(0xa0000003);
        assert_eq!(present.reparse_tag(), Some(0));
    }

    #[test]
    fn hardlink_owner_keeps_allocation_and_each_link_keeps_logical_size() {
        let (mut tree, mut state) = test_tree();
        test_file(&mut state, &mut tree, "Żółć-💾", Some(4096));
        test_file(&mut state, &mut tree, "alpha", Some(4096));
        state.hardlinks.insert(99, vec![1, 2]);
        let cancel = AtomicBool::new(false);
        state
            .deduplicate(Path::new("X:\\"), &mut tree, &cancel)
            .unwrap();
        state.aggregate(&mut tree, &cancel).unwrap();
        assert_eq!(tree.nodes[0].logical, Some(128));
        assert_eq!(tree.nodes[0].allocated, Some(4096));
        assert_eq!(tree.nodes[0].files, 2);
        assert_eq!(tree.nodes[1].allocated, Some(0));
        assert!(tree.nodes[1].hardlink_alias);
        assert_eq!(tree.nodes[2].allocated, Some(4096));
    }

    #[test]
    fn hardlink_order_uses_invariant_lowercase_then_exact_code_points() {
        let (mut tree, mut state) = test_tree();
        test_file(&mut state, &mut tree, "ä", Some(4096));
        test_file(&mut state, &mut tree, "Ä", Some(4096));
        test_file(&mut state, &mut tree, "\u{1f4be}", Some(4096));
        test_file(&mut state, &mut tree, "\u{e000}", Some(4096));
        let unpaired = Node::new(vec![0xd800], Some(0), false, Some(64), Some(4096));
        state.add(&mut tree, unpaired, false);
        test_file(&mut state, &mut tree, "\u{1f600}", Some(4096));
        state.hardlinks.insert(99, vec![1, 2]);
        state.hardlinks.insert(100, vec![3, 4]);
        state.hardlinks.insert(101, vec![5, 6]);
        let cancel = AtomicBool::new(false);
        state
            .deduplicate(Path::new("X:\\"), &mut tree, &cancel)
            .unwrap();
        assert!(tree.nodes[1].hardlink_alias);
        assert!(!tree.nodes[2].hardlink_alias);
        assert!(tree.nodes[3].hardlink_alias);
        assert!(!tree.nodes[4].hardlink_alias);
        assert!(!tree.nodes[5].hardlink_alias);
        assert!(tree.nodes[6].hardlink_alias);
        assert_eq!(tree.nodes[5].name, [0xd800]);
        assert_eq!(code_points(&[0xd800, 0xd83d, 0xdcbe]), [0xd800, 0x1f4be]);
    }

    #[test]
    fn skipped_reparse_directory_has_no_allocation_and_marks_parent_partial() {
        let (mut tree, mut state) = test_tree();
        let mut node = Node::new(
            "junction".encode_utf16().collect(),
            Some(0),
            true,
            Some(0),
            None,
        );
        node.link = true;
        node.partial = true;
        state.add(&mut tree, node, true);
        let cancel = AtomicBool::new(false);
        state.aggregate(&mut tree, &cancel).unwrap();
        assert!(tree.nodes[0].partial && tree.nodes[0].allocated_partial);
        assert_eq!(tree.nodes[0].logical, Some(0));
        assert_eq!(tree.nodes[0].allocated, None);
        assert_eq!(tree.nodes[0].folders, 1);
        assert!(tree.nodes[1].children.is_empty());
    }

    #[test]
    fn namespace_registration_ignores_dos_and_matches_full_parent_reference() {
        let parent = (2u64 << 48) | 32;
        let mut children = HashMap::new();
        let names = vec![
            Name {
                parent,
                namespace: 2,
                text: "SHORT~1".encode_utf16().collect(),
            },
            Name {
                parent,
                namespace: 1,
                text: "Żółć-💾".encode_utf16().collect(),
            },
            Name {
                parent,
                namespace: 3,
                text: "Żółć-💾".encode_utf16().collect(),
            },
        ];
        let expected = names[1].text.clone();
        assert_eq!(
            register_names(&mut children, &RandomState::new(), 123, names),
            0
        );
        assert_eq!(children.len(), 1);
        assert!(!children.contains_key(&((3u64 << 48) | 32)));
        assert_eq!(children[&parent].entries.len(), 1);
        assert_eq!(children[&parent].entries[0].name.as_ref(), expected);
        assert_eq!(children[&parent].entries[0].reference, 123);
        assert!(children[&parent].conflicts.is_empty());
        let directory = |tag| {
            traversable(&IndexedRecord::new(&Record {
                directory: true,
                attributes: Some(BLOCKED),
                reparse_tag: Some(tag),
                ..Record::default()
            }))
        };
        for tag in [0, WOF, 0xa0000003, 0xa000000c, 0x9000001c] {
            assert!(!directory(tag), "{tag:#x}");
        }
        for tag in [0x9000001a, 0x9000601a, 0x9000f01a] {
            assert!(directory(tag), "{tag:#x}");
        }
    }

    #[test]
    fn cloud_files_count_only_their_local_data() {
        let file = |logical, allocated, resident| {
            cloud_metrics(&IndexedRecord::new(&Record {
                attributes: Some(0x200 | BLOCKED),
                logical,
                allocated,
                resident,
                data_flags: DATA_SPARSE,
                reparse_tag: Some(0x9000601a),
                ..Record::default()
            }))
        };
        assert_eq!(file(Some(9_000), Some(0), false), Some((9_000, 0, None)));
        assert_eq!(
            file(Some(9_000), Some(4_096), false),
            Some((9_000, 4_096, None))
        );
        assert_eq!(file(Some(20), None, true), Some((20, 24, None)));
        assert_eq!(file(None, None, false), None);
    }

    #[test]
    fn namespace_hash_collisions_preserve_distinct_names_and_conflicting_references() {
        let mut siblings = Siblings::default();
        siblings.insert(17, vec![65], 1);
        siblings.insert(17, vec![66], 2);
        siblings.insert(17, vec![65], 3);
        siblings.insert(17, vec![65], 3);

        assert_eq!(siblings.find(17, &[65]), Some(0));
        assert_eq!(siblings.find(17, &[66]), Some(1));
        assert_eq!(siblings.find(17, &[67]), None);
        assert_eq!(siblings.entries.len(), 2);
        assert_eq!(siblings.entries[0].reference, 1);
        assert_eq!(siblings.entries[1].reference, 2);
        assert_eq!(siblings.conflicts[&0], [3]);
        assert!(!siblings.conflicts.contains_key(&1));
    }

    #[test]
    fn index_preserves_hardlink_count_when_releasing_parsed_names() {
        let parent = (1 << 48) | ROOT_RECORD;
        let mut index = Index::default();
        for (offset, has_list, expected_links) in [(0, false, 1), (1, true, 2)] {
            let ordinal = RESERVED + offset;
            let names = [(2, "LONG~1"), (1, "long filename")]
                .into_iter()
                .map(|(namespace, text)| Name {
                    parent,
                    namespace,
                    text: text.encode_utf16().collect(),
                })
                .collect();
            index.insert(
                ordinal,
                Record {
                    sequence: 1,
                    links: 2,
                    names,
                    has_list,
                    ..Record::default()
                },
            );
            let record = &index.records[&((1 << 48) | ordinal)];
            assert_eq!(record.links, expected_links);
        }
    }

    #[test]
    fn root_resolution_rejects_junction_reported_in_an_extension() {
        let cancelled = AtomicBool::new(false);
        let root = (1 << 48) | ROOT_RECORD;
        let reference = (1 << 48) | RESERVED;
        let extension = (2 << 48) | (RESERVED + 1);
        let folder: Vec<u16> = "selected".encode_utf16().collect();
        let mut index = Index::default();
        index.insert(
            ROOT_RECORD,
            Record {
                sequence: 1,
                directory: true,
                attributes: Some(0),
                ..Record::default()
            },
        );
        index.insert(
            RESERVED,
            Record {
                sequence: 1,
                directory: true,
                attributes: Some(0),
                names: vec![Name {
                    parent: root,
                    namespace: 1,
                    text: folder.clone(),
                }],
                has_list: true,
                extensions: Some(vec![extension]),
                ..Record::default()
            },
        );
        assert_eq!(
            index
                .resolve_root(&["SELECTED".encode_utf16().collect()], &cancelled)
                .unwrap(),
            (reference, PathBuf::from(r"\selected"))
        );
        index.insert(
            RESERVED + 1,
            Record {
                sequence: 2,
                base: reference,
                reparse_tag: Some(0xa0000003),
                ..Record::default()
            },
        );
        index.resolve_extensions(&cancelled).unwrap();
        assert_eq!(
            index.resolve_root(&[folder], &cancelled).unwrap_err(),
            "Selected path includes an unverified directory or reparse point"
        );
    }

    #[test]
    fn sizes_from_an_extension_replace_only_unknown_sizes() {
        let extension = Record {
            logical: Some(1_000),
            allocated: Some(4_096),
            ..Record::default()
        };
        let mut base = IndexedRecord::new(&Record {
            attributes: Some(0x20),
            has_list: true,
            ..Record::default()
        });
        base.merge_sizes(&Record::default());
        assert_eq!(parsed_metrics(&base), None);
        base.merge_sizes(&extension);
        assert_eq!(parsed_metrics(&base), Some((1_000, 4_096, None)));
        base.merge_sizes(&extension);
        assert_eq!(parsed_metrics(&base), None);
    }

    const ROOT: u64 = (1 << 48) | ROOT_RECORD;

    fn test_index() -> Index {
        let mut index = Index::default();
        index.insert(
            ROOT_RECORD,
            Record {
                sequence: 1,
                directory: true,
                attributes: Some(0),
                ..Record::default()
            },
        );
        index
    }

    fn test_record(parent: u64, name: &str) -> Record {
        Record {
            sequence: 1,
            links: 1,
            attributes: Some(0),
            logical: Some(100),
            allocated: Some(4096),
            names: vec![Name {
                parent,
                namespace: 1,
                text: name.encode_utf16().collect(),
            }],
            ..Record::default()
        }
    }

    fn build(mut index: Index, selected: u64) -> Tree {
        let cancel = AtomicBool::new(false);
        index.resolve_extensions(&cancel).unwrap();
        let path = Path::new("X:\\");
        let (mut tree, mut state) = index
            .tree(path, vec![88], selected, 0, &Volume::unavailable(), &cancel)
            .unwrap();
        state.deduplicate(path, &mut tree, &cancel).unwrap();
        state.aggregate(&mut tree, &cancel).unwrap();
        tree
    }

    fn assert_incomplete(tree: &Tree, errors: usize) {
        assert_eq!(tree.errors, errors);
        assert!(tree.nodes[0].partial && tree.nodes[0].allocated_partial);
    }

    #[test]
    fn record_limit_follows_free_memory_and_keeps_the_previous_capacity() {
        const GIB: u64 = 1 << 30;
        assert_eq!(record_limit(None), MIN_RECORD_LIMIT);
        assert_eq!(record_limit(Some(GIB)), MIN_RECORD_LIMIT);
        assert_eq!(record_limit(Some(8 * GIB)), 12 << 20);
        for gib in [2, 8, 64] {
            let limit = record_limit(Some(gib * GIB)) as u64;
            assert!(limit * BYTES_PER_RECORD <= gib * GIB / 4 * 3);
        }
        assert!(record_limit(Some(u64::MAX)) > MIN_RECORD_LIMIT);
    }

    #[test]
    fn exceeding_the_record_limit_fails_before_storing_more_records() {
        let mut index = test_index();
        index
            .accept(RESERVED, Some(test_record(ROOT, "a")), 3)
            .unwrap();
        let extension = Record {
            base: (1 << 48) | RESERVED,
            ..test_record(ROOT, "b")
        };
        index.accept(RESERVED + 1, Some(extension), 3).unwrap();
        let error = index
            .accept(RESERVED + 2, Some(test_record(ROOT, "c")), 3)
            .unwrap_err();
        assert!(error.contains("Not enough free memory"));
        assert_eq!((index.records.len(), index.extensions.len()), (2, 1));
        index.accept(RESERVED + 3, None, 3).unwrap();
        assert_eq!(index.lost, 1);
    }

    #[test]
    fn lost_records_mark_the_selected_root_incomplete_and_keep_other_files() {
        let folder = (1 << 48) | RESERVED;
        let index = |lost: &[u64]| {
            let mut index = test_index();
            index.insert(
                RESERVED,
                Record {
                    directory: true,
                    ..test_record(ROOT, "folder")
                },
            );
            index.insert(RESERVED + 1, test_record(folder, "file"));
            for &ordinal in lost {
                index.lose_record(ordinal);
            }
            index
        };
        for selected in [ROOT, folder] {
            // A damaged reserved record cannot hide an item in the tree.
            let complete = build(index(&[8]), selected);
            assert_eq!(complete.errors, 0);
            assert!(!complete.nodes[0].partial && !complete.nodes[0].allocated_partial);

            let tree = build(index(&[40, 41]), selected);
            assert_incomplete(&tree, 2);
            assert_eq!(tree.nodes[0].logical, Some(100));
            assert_eq!(tree.nodes[0].allocated, Some(4096));
            assert_eq!(tree.nodes[0].files, 1);
            let file = tree.nodes.last().unwrap();
            assert!(!file.partial && !file.allocated_partial);
        }
    }

    #[test]
    fn unknown_data_stays_in_the_tree_as_a_partial_file_when_windows_cannot_read_it() {
        let mut index = test_index();
        index.insert(RESERVED, test_record(ROOT, "good"));
        index.insert(
            RESERVED + 1,
            Record {
                logical: None,
                allocated: None,
                ..test_record(ROOT, "unknown")
            },
        );
        let tree = build(index, ROOT);
        assert_incomplete(&tree, 1);
        assert_eq!(tree.nodes[0].files, 2);
        assert_eq!(tree.nodes[0].logical, Some(100));
        assert!(!tree.nodes[1].partial);
        assert!(tree.nodes[2].partial && tree.nodes[2].allocated_partial);
        assert_eq!(tree.nodes[2].logical, None);
    }

    #[test]
    fn file_in_a_folder_created_during_the_scan_leaves_an_incomplete_tree() {
        let mut index = test_index();
        index.insert(RESERVED, test_record(ROOT, "file"));
        // The folder reused a record that had already been passed.
        let folder = (2 << 48) | (RESERVED + 1);
        index.insert(RESERVED + 2, test_record(folder, "new"));
        let tree = build(index, ROOT);
        assert_incomplete(&tree, 1);
        assert_eq!(tree.nodes[0].files, 1);
    }

    #[test]
    fn inconsistent_extensions_and_names_leave_an_incomplete_tree() {
        let base = (1 << 48) | RESERVED;
        let extension = (1 << 48) | (RESERVED + 1);
        let listed = |targets| Record {
            has_list: true,
            extensions: Some(targets),
            ..test_record(ROOT, "file")
        };
        let stale = || Record {
            base,
            ..test_record(ROOT, "stale")
        };

        let mut missing_extension = test_index();
        missing_extension.insert(RESERVED, listed(vec![base, extension]));
        let mut missing_base = test_index();
        missing_base.insert(RESERVED + 1, stale());
        let mut base_without_list = test_index();
        base_without_list.insert(RESERVED, test_record(ROOT, "file"));
        base_without_list.insert(RESERVED + 1, stale());
        let mut unlisted_extension = test_index();
        unlisted_extension.insert(RESERVED, listed(vec![base]));
        unlisted_extension.insert(RESERVED + 1, stale());
        let mut invalid_name = test_index();
        invalid_name.insert(RESERVED, test_record(ROOT, "file:stream"));

        for (index, files) in [
            (missing_extension, 1),
            (missing_base, 0),
            (base_without_list, 1),
            (unlisted_extension, 1),
            (invalid_name, 0),
        ] {
            let tree = build(index, ROOT);
            assert_incomplete(&tree, 1);
            assert_eq!(tree.nodes[0].files, files);
        }

        let mut consistent = test_index();
        consistent.insert(
            RESERVED,
            Record {
                links: 2,
                logical: None,
                allocated: None,
                ..listed(vec![base, extension])
            },
        );
        consistent.insert(RESERVED + 1, stale());
        let tree = build(consistent, ROOT);
        assert_eq!((tree.errors, tree.nodes[0].files), (0, 2));
        assert_eq!(tree.nodes[0].allocated, Some(4096));
        assert!(!tree.nodes[0].partial && !tree.nodes[0].allocated_partial);
    }

    fn test_tree() -> (Tree, BuildState) {
        let mut tree = Tree {
            nodes: Vec::new(),
            serial: 0,
            errors: 0,
            skipped: 0,
        };
        let mut state = BuildState::default();
        let root = Node::new(
            "X:\\".encode_utf16().collect(),
            None,
            true,
            Some(0),
            Some(0),
        );
        state.add(&mut tree, root, false);
        (tree, state)
    }

    fn test_file(state: &mut BuildState, tree: &mut Tree, name: &str, allocation: Option<u64>) {
        let node = Node::new(
            name.encode_utf16().collect(),
            Some(0),
            false,
            Some(64),
            allocation,
        );
        state.add(tree, node, false);
    }
}
