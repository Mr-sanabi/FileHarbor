//! Compares the duplicate search before the optimization, the prototype and the current sources.
#[allow(dead_code)]
mod baseline;
#[allow(dead_code)]
mod current;
use baseline::search::prototype::{self, Sample};
use std::alloc::{GlobalAlloc, Layout, System};
use std::os::windows::{
    ffi::OsStrExt,
    fs::{MetadataExt, OpenOptionsExt},
    io::AsRawHandle,
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant, UNIX_EPOCH};
use std::{
    fs,
    path::{Path, PathBuf},
};

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        PEAK.fetch_max(
            LIVE.fetch_add(layout.size(), Relaxed) + layout.size(),
            Relaxed,
        );
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        System.dealloc(pointer, layout)
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> isize;
    fn GetProcessIoCounters(process: isize, counters: *mut [u64; 6]) -> i32;
    fn GetFileInformationByHandleEx(
        file: *mut std::ffi::c_void,
        class: i32,
        info: *mut std::ffi::c_void,
        len: u32,
    ) -> i32;
}
fn bytes_read() -> u64 {
    let mut counters = [0; 6];
    assert_ne!(
        unsafe { GetProcessIoCounters(GetCurrentProcess(), &mut counters) },
        0
    );
    counters[3]
}

struct Trees {
    baseline: baseline::scan::Tree,
    current: current::scan::Tree,
    files: Vec<PathBuf>,
}

/// Builds the same tree for both versions, with file references as in an MFT scan.
fn load(root: &Path) -> Trees {
    let name: Vec<u16> = root.as_os_str().encode_wide().collect();
    let mut old = vec![baseline::scan::Node::new(
        name.clone(),
        None,
        true,
        Some(0),
        None,
    )];
    let mut new = vec![current::scan::Node::new(name, None, true, Some(0), None)];
    let (mut serial, mut files, mut pending) = (0, Vec::new(), vec![(0, root.to_path_buf())]);
    while let Some((parent, path)) = pending.pop() {
        for entry in fs::read_dir(&path).into_iter().flatten().flatten() {
            let Ok(data) = entry.metadata() else { continue };
            // Offline, reparse and recall attributes.
            if data.file_attributes() & 0x44_1400 != 0 {
                continue;
            }
            let (mut size, mut modified, mut reference) = (data.len(), data.modified().ok(), 0);
            if !data.is_dir() {
                if let Ok(file) = fs::File::open(entry.path()) {
                    // Directory entries of hard links can be stale.
                    let data = file.metadata().unwrap();
                    (size, modified) = (data.len(), data.modified().ok());
                    let mut id = [0; 3];
                    if unsafe {
                        GetFileInformationByHandleEx(
                            file.as_raw_handle(),
                            18,
                            (&raw mut id).cast(),
                            24,
                        )
                    } != 0
                    {
                        (serial, reference) = (id[0], id[1]);
                    }
                }
            }
            let modified = modified
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|time| time.as_millis() as i64);
            let name: Vec<u16> = entry.file_name().encode_wide().collect();
            let id = old.len();
            let mut node = baseline::scan::Node::new(
                name.clone(),
                Some(parent),
                data.is_dir(),
                Some(size),
                None,
            );
            node.set_modified(modified);
            node.reference = reference;
            old.push(node);
            old[parent].children.push(id);
            let mut node =
                current::scan::Node::new(name, Some(parent), data.is_dir(), Some(size), None);
            node.set_modified(modified);
            node.reference = reference;
            new.push(node);
            new[parent].children.push(id);
            if data.is_dir() {
                pending.push((id, entry.path()));
            } else {
                files.push(entry.path());
            }
        }
    }
    Trees {
        baseline: baseline::scan::Tree {
            nodes: old,
            serial,
            errors: 0,
            skipped: 0,
        },
        current: current::scan::Tree {
            nodes: new,
            serial,
            errors: 0,
            skipped: 0,
        },
        files,
    }
}

/// Opening a file without buffering makes NTFS drop its cached pages.
fn drop_cache(files: &[PathBuf]) {
    for file in files {
        let _ = fs::OpenOptions::new()
            .read(true)
            .custom_flags(0x2000_0000)
            .open(file);
    }
}

#[derive(Debug, PartialEq)]
struct Outcome {
    groups: Vec<(u64, usize, Option<u64>, bool, Vec<usize>)>,
    skipped: (usize, usize),
    changed: Vec<usize>,
}

macro_rules! outcome {
    ($search:expr) => {{
        let search = &$search;
        Outcome {
            groups: search
                .groups
                .iter()
                .map(|g| {
                    (
                        g.size,
                        g.copies,
                        g.allocated,
                        g.allocated_partial,
                        g.files.clone(),
                    )
                })
                .collect(),
            skipped: (search.skipped.other, search.skipped.wof),
            changed: search.changed.clone(),
        }
    }};
}

impl Outcome {
    /// The prototype does not keep the encounter order.
    fn sorted(mut self) -> Self {
        self.groups
            .iter_mut()
            .for_each(|group| group.4.sort_unstable());
        self.groups.sort();
        self.changed.sort_unstable();
        self
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Version {
    Baseline,
    Prototype(usize, usize),
    Current,
}

struct Run {
    time: Duration,
    read: u64,
    peak: usize,
    kept: usize,
    outcome: Outcome,
}

fn run(version: Version, trees: &Trees, root: &Path) -> Run {
    let cancel = AtomicBool::new(false);
    let (read, live) = (bytes_read(), LIVE.load(Relaxed));
    PEAK.store(live, Relaxed);
    let start = Instant::now();
    macro_rules! measure {
        ($search:expr) => {{
            let search = $search.unwrap();
            let time = start.elapsed();
            Run {
                time,
                read: bytes_read() - read,
                peak: PEAK.load(Relaxed) - live,
                kept: LIVE.load(Relaxed) - live,
                outcome: outcome!(search),
            }
        }};
    }
    match version {
        Version::Baseline => measure!(baseline::search::find_duplicates(
            &trees.baseline,
            root,
            0,
            &cancel
        )),
        Version::Current => measure!(current::search::find_duplicates(
            &trees.current,
            root,
            0,
            &cancel
        )),
        Version::Prototype(head, tail) => {
            measure!(prototype::find(
                &trees.baseline,
                root,
                0,
                Sample { head, tail },
                &cancel
            ))
        }
    }
}

fn bench(name: &str, root: &Path, versions: &[(&str, Version)], rounds: usize, live_data: bool) {
    let root = root.canonicalize().unwrap();
    let start = Instant::now();
    let trees = load(&root);
    let loaded = start.elapsed();
    let total: u64 = trees
        .baseline
        .nodes
        .iter()
        .skip(1)
        .filter(|n| !n.directory)
        .filter_map(|n| n.logical)
        .sum();
    println!(
        "\n{name}: {} files, {:.0} MB",
        trees.files.len(),
        total as f64 / 1e6
    );
    // The first pass after files appear is slower for any version, so it is not measured.
    let first = run(Version::Baseline, &trees, &root);
    if live_data {
        println!(
            "  loaded in {:.1} s, first baseline: {:.1} s",
            loaded.as_secs_f64(),
            first.time.as_secs_f64()
        );
    }
    let expected = first.outcome;
    println!(
        "{} groups, {} skipped, {} changed",
        expected.groups.len(),
        expected.skipped.0,
        expected.changed.len()
    );
    let mut results: Vec<[Vec<Run>; 2]> = versions.iter().map(|_| Default::default()).collect();
    for round in 0..rounds {
        for step in 0..versions.len() {
            let index = (step + round) % versions.len();
            for warm in [false, true] {
                if !warm {
                    drop_cache(&trees.files);
                }
                let run = run(versions[index].1, &trees, &root);
                if live_data {
                    let state = if warm { "warm" } else { "cold" };
                    println!(
                        "  {state} {}: {:.1} s",
                        versions[index].0,
                        run.time.as_secs_f64()
                    );
                    explain(&expected, &run.outcome);
                }
                results[index][usize::from(warm)].push(run);
            }
        }
    }
    let expected_sorted = outcome_copy(&expected).sorted();
    for ((name, version), [cold, warm]) in versions.iter().zip(&mut results) {
        let same = cold.iter().chain(&*warm).all(|run| match version {
            Version::Prototype(..) => outcome_copy(&run.outcome).sorted() == expected_sorted,
            _ => run.outcome == expected,
        });
        assert!(same || live_data, "{name} differs");
        let time = |runs: &mut Vec<Run>| {
            runs.sort_by_key(|run| run.time);
            let ms = |run: &Run| run.time.as_secs_f64() * 1e3;
            format!(
                "{:9.1} ms ({:.1}..{:.1})",
                ms(&runs[runs.len() / 2]),
                ms(&runs[0]),
                ms(&runs[runs.len() - 1])
            )
        };
        let (read, peak, kept) = (cold[0].read, cold[0].peak, cold[0].kept);
        println!(
            "{name:8} cold {}  warm {}  read {:9.2} MB  heap peak {:6.2} MB, kept {:6.2} MB{}",
            time(cold),
            time(warm),
            read as f64 / 1e6,
            peak as f64 / 1e6,
            kept as f64 / 1e6,
            if same { "" } else { "  RESULT DIFFERS" }
        );
    }
}

/// Shows whether a difference in a real directory comes from files changed meanwhile.
fn explain(expected: &Outcome, found: &Outcome) {
    if expected == found {
        return;
    }
    let only = |a: &Outcome, b: &Outcome| {
        a.groups
            .iter()
            .filter(|group| !b.groups.contains(group))
            .count()
    };
    println!(
        "  differs from the first search: {} groups gone, {} new, changed {} -> {}, skipped {} -> {}",
        only(expected, found), only(found, expected),
        expected.changed.len(), found.changed.len(), expected.skipped.0, found.skipped.0
    );
    for group in expected
        .groups
        .iter()
        .filter(|group| !found.groups.contains(group))
        .take(2)
    {
        let peer = found.groups.iter().find(|other| other.4[0] == group.4[0]);
        println!("    {group:?}\n    {peer:?}");
    }
}

fn outcome_copy(outcome: &Outcome) -> Outcome {
    Outcome {
        groups: outcome.groups.clone(),
        skipped: outcome.skipped,
        changed: outcome.changed.clone(),
    }
}

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, limit: usize) -> usize {
        (self.next() >> 8) as usize % limit
    }
    fn bytes(&mut self, length: usize) -> Vec<u8> {
        (0..length.div_ceil(8))
            .flat_map(|_| self.next().to_le_bytes())
            .take(length)
            .collect()
    }
}

const SIZES: [usize; 8] = [0, 1, 8192, 8193, 65_535, 65_536, 65_537, 70_000];

/// Content that often matches another file completely or only in its sampled ends.
fn content(random: &mut Random) -> Vec<u8> {
    let mut bytes = vec![7; SIZES[random.below(SIZES.len())]];
    let length = bytes.len();
    if length != 0 {
        match random.below(5) {
            0 => bytes[0] = random.below(3) as u8,
            1 => bytes[length / 2] = random.below(3) as u8,
            2 => bytes[length - 1] = random.below(3) as u8,
            _ => {}
        }
    }
    bytes
}

/// Changes random files. Returns handles that block reading.
///
/// Without `names`, hard links are neither renamed nor removed, so no file changes
/// only its link count and metadata time.
fn disturb(random: &mut Random, files: &[PathBuf], linked: &[bool], names: bool) -> Vec<fs::File> {
    let mut locks = Vec::new();
    for (file, &linked) in files.iter().zip(linked) {
        match random.below(12) {
            1 | 2 if linked && !names => {}
            0 => drop(fs::write(file, content(random))),
            1 => drop(fs::remove_file(file)),
            2 if file.exists() => {
                // Keep the old file so that the new one cannot reuse its record.
                let old = file.with_extension(format!("old{}", random.next()));
                let bytes = fs::read(file).unwrap_or_default();
                if fs::rename(file, old).is_ok() {
                    fs::write(file, bytes).unwrap();
                }
            }
            3 => locks.extend(fs::OpenOptions::new().read(true).share_mode(0).open(file)),
            4 if !file.exists() => fs::write(file, content(random)).unwrap(),
            _ => {}
        }
    }
    locks
}

fn same_content(paths: &[PathBuf], ids: &[usize]) -> bool {
    let first = fs::read(&paths[ids[0] - 1]).unwrap();
    ids.iter()
        .all(|&id| fs::read(&paths[id - 1]).unwrap() == first)
}

/// Searches and repeated rechecks of random trees must match the baseline exactly.
///
/// In every third tree, hard links are also renamed and removed between rechecks. The baseline
/// then reports an unpublished file as changed although its content, size and time are the same.
/// The current version reads that file again, so there it may report fewer changed files.
fn check_random(work: &Path) {
    let cancel = AtomicBool::new(false);
    let (mut groups, mut changed, mut skipped, mut rechecks, mut metadata_only) = (0, 0, 0, 0, 0);
    for seed in 1..=150u64 {
        let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let root = work.join(format!("random-{seed}"));
        fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let names = seed % 3 == 0;
        let mut files: Vec<PathBuf> = Vec::new();
        let mut linked = Vec::new();
        for index in 0..60 {
            let path = root.join(index.to_string());
            if index > 4 && random.below(6) == 0 {
                let source = random.below(files.len());
                fs::hard_link(&files[source], &path).unwrap();
                linked[source] = true;
                linked.push(true);
            } else {
                fs::write(&path, content(&mut random)).unwrap();
                linked.push(false);
            }
            files.push(path);
        }
        let trees = load(&root);
        std::thread::sleep(Duration::from_millis(3));
        let mut locks = disturb(&mut random, &files, &linked, true);
        let mut old =
            baseline::search::find_duplicates(&trees.baseline, &root, 0, &cancel).unwrap();
        let mut new = current::search::find_duplicates(&trees.current, &root, 0, &cancel).unwrap();
        for step in 0..4 {
            let (expected, found) = (outcome!(old), outcome!(new));
            for group in &found.groups {
                assert!(
                    same_content(&trees.files, &group.4),
                    "seed {seed}, step {step}"
                );
            }
            if expected != found {
                // The snapshot still describes every file that only the baseline calls changed.
                assert!(
                    names && step != 0,
                    "seed {seed}, step {step}:\n{expected:?}\n{found:?}"
                );
                assert!(found.changed.iter().all(|id| expected.changed.contains(id)));
                for id in expected
                    .changed
                    .iter()
                    .filter(|id| !found.changed.contains(id))
                {
                    let (node, data) = (
                        &trees.baseline.nodes[*id],
                        trees.files[id - 1].metadata().unwrap(),
                    );
                    let modified = data.modified().unwrap().duration_since(UNIX_EPOCH).unwrap();
                    assert_eq!(node.logical, Some(data.len()));
                    assert_eq!(node.modified(), Some(modified.as_millis() as i64));
                    metadata_only += 1;
                }
                // Later rechecks start from different results and cannot be compared.
                break;
            }
            for &id in expected.groups.iter().flat_map(|group| &group.4) {
                assert_eq!(old.allocated(id), new.allocated(id));
            }
            groups += expected.groups.len();
            changed += expected.changed.len();
            skipped += expected.skipped.0;
            rechecks += usize::from(step != 0);
            std::thread::sleep(Duration::from_millis(3));
            drop(locks);
            locks = disturb(&mut random, &files, &linked, names);
            old = baseline::search::recheck_duplicates(&trees.baseline, &root, &old, &cancel)
                .unwrap();
            new =
                current::search::recheck_duplicates(&trees.current, &root, &new, &cancel).unwrap();
        }
        drop(locks);
        fs::remove_dir_all(&root).unwrap();
    }
    println!("random: 150 trees and {rechecks} rechecks match the baseline ({groups} groups, {changed} changed, {skipped} skipped)");
    println!("random: {metadata_only} files changed only in metadata, and only the baseline reported them");
}

const COMPARED: [(&str, Version); 2] = [
    ("baseline", Version::Baseline),
    ("current", Version::Current),
];

fn check(work: &Path) {
    check_random(work);
    let many = work.join("many");
    fs::create_dir(&many).unwrap();
    for i in 0..10_000u64 {
        fs::write(many.join(i.to_string()), i.to_le_bytes()).unwrap();
    }
    bench(
        "10000 different files of one size",
        &many,
        &COMPARED,
        1,
        false,
    );

    let file = work.join("cache");
    fs::write(&file, vec![1; 256 << 20]).unwrap();
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .sync_all()
        .unwrap();
    let mut buffer = vec![0; 1 << 20];
    for purge in [true, false, true, false] {
        if purge {
            drop_cache(std::slice::from_ref(&file));
        }
        let (mut input, start) = (fs::File::open(&file).unwrap(), Instant::now());
        while std::io::Read::read(&mut input, &mut buffer).unwrap() > 0 {}
        let state = if purge { "after purge" } else { "warm" };
        println!(
            "plain read of 268 MB, {state}: {:.1} ms",
            start.elapsed().as_secs_f64() * 1e3
        );
    }
}

fn synthetic(work: &Path) {
    let mut random = Random(1);
    let dir = |name: &str| {
        let path = work.join(name);
        fs::create_dir(&path).unwrap();
        path
    };
    const BIG: usize = 32 << 20;
    let unique = dir("unique");
    for i in 0..12 {
        fs::write(unique.join(format!("{i}")), random.bytes(BIG)).unwrap();
    }
    let copies = dir("copies");
    for i in 0..6 {
        let data = random.bytes(BIG);
        for copy in 0..2 {
            fs::write(copies.join(format!("{i}-{copy}")), &data).unwrap();
        }
    }
    let middle = dir("middle");
    let mut data = random.bytes(BIG);
    for i in 0..12 {
        data[BIG / 2] = i;
        fs::write(middle.join(format!("{i}")), &data).unwrap();
    }
    let links = dir("links");
    for i in 0..3 {
        let first = links.join(format!("{i}-0"));
        fs::write(&first, random.bytes(BIG)).unwrap();
        for link in 1..4 {
            fs::hard_link(&first, links.join(format!("{i}-{link}"))).unwrap();
        }
    }
    let small = dir("small");
    for i in 0..6000usize {
        let mut data = random.bytes(512 * (1 + i % 60));
        if i % 10 == 0 {
            data.fill(7);
        }
        fs::write(small.join(format!("{i}")), data).unwrap();
    }
    let versions = [
        COMPARED[0],
        ("4K+4K", Version::Prototype(4096, 4096)),
        COMPARED[1],
    ];
    for (name, root) in [
        ("unique, same size", &unique),
        ("real copies", &copies),
        ("differ only in the middle", &middle),
        ("hard links", &links),
        ("small files", &small),
    ] {
        bench(name, root, &versions, 3, false);
    }
}

fn main() {
    let mut arguments = std::env::args_os().skip(1);
    let mode = arguments.next().expect("mode");
    if mode == "real" {
        // Real directories are only read. Other programs may change them during the run.
        let rounds = arguments
            .next()
            .and_then(|text| text.to_str()?.parse().ok());
        let rounds = rounds.expect("number of rounds");
        for root in arguments.map(PathBuf::from) {
            bench(&root.display().to_string(), &root, &COMPARED, rounds, true);
        }
        return;
    }
    let work = PathBuf::from(arguments.next().expect("work directory"));
    fs::create_dir(&work).expect("work directory must not exist");
    if mode == "check" {
        check(&work)
    } else {
        synthetic(&work)
    }
    fs::remove_dir_all(&work).unwrap();
}
