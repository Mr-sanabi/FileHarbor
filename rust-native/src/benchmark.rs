use crate::scan::{ScanStages, Tree};
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::PathBuf;
use std::time::Duration;

#[link(name = "kernel32")]
extern "system" {
    fn QueryPerformanceCounter(value: *mut i64) -> i32;
    fn QueryPerformanceFrequency(value: *mut i64) -> i32;
}

fn timestamp() -> u128 {
    let (mut counter, mut frequency) = (0, 0);
    unsafe {
        QueryPerformanceCounter(&mut counter);
        QueryPerformanceFrequency(&mut frequency);
    }
    counter as u128 * 1_000_000_000 / frequency as u128
}

#[derive(Clone)]
pub struct Events(PathBuf);

impl Events {
    pub fn from_environment() -> Option<Self> {
        std::env::var_os("FILEHARBOR_BENCHMARK_EVENTS").map(|path| Self(path.into()))
    }

    fn write(&self, event: &str, extra: &[u8]) -> io::Result<()> {
        let mut line = format!(
            r#"{{"event":"{event}","ns":{},"pid":{}"#,
            timestamp(),
            std::process::id()
        )
        .into_bytes();
        line.extend_from_slice(extra);
        line.extend_from_slice(b"}\n");
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.0)?
            .write_all(&line)
    }

    pub fn emit(&self, event: &str) -> io::Result<()> {
        self.write(event, b"")
    }

    pub fn failure(&self, error: &str) -> io::Result<()> {
        let mut extra = br#","error":"#.to_vec();
        crate::write_string(&mut extra, &error.encode_utf16().collect::<Vec<_>>())?;
        self.write("failed", &extra)
    }

    pub fn model_ready(
        &self,
        tree: &Tree,
        reader: &str,
        stages: ScanStages,
        elapsed: Duration,
    ) -> io::Result<()> {
        let root = &tree.nodes[0];
        let mut extra = format!(
            concat!(
                r#","scanner":"MFT","reader":"{}","fallback":null,"files":{},"folders":{},"errors":{},"skipped":{}"#,
                r#","partial":{},"allocated_partial":{},"mft_read_ns":{},"parse_ns":{},"tree_ns":{},"aggregation_ns":{}"#,
                r#","scan_elapsed_ns":{},"logical_bytes":"#
            ),
            reader, root.files, root.folders, tree.errors, tree.skipped, root.partial, root.allocated_partial,
            stages.mft_read.as_nanos(), stages.parse.as_nanos(), stages.tree.as_nanos(),
            stages.aggregation.as_nanos(), elapsed.as_nanos(),
        ).into_bytes();
        crate::write_size(&mut extra, root.logical)?;
        extra.extend_from_slice(br#","allocated_bytes":"#);
        crate::write_size(&mut extra, root.allocated)?;
        self.write("model_ready", &extra)
    }
}
