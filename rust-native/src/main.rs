#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod benchmark;
mod dll_search;
mod scan;
mod search;
mod shell;
mod ui;
mod windows_path;

use scan::{Node, Reader, Tree};
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

struct Arguments {
    root: Option<PathBuf>,
    output: Option<PathBuf>,
    reader: Reader,
}

fn arguments() -> Result<Arguments, String> {
    let mut args = std::env::args_os().skip(1);
    let mut options = Arguments {
        root: None,
        output: None,
        reader: Reader::Ioctl,
    };
    while let Some(flag) = args.next() {
        let value = |value: Option<OsString>| {
            value.ok_or_else(|| format!("Missing value for {}", flag.to_string_lossy()))
        };
        match flag.to_str() {
            Some("--scan-root") => options.root = Some(value(args.next())?.into()),
            Some("--scan-json") => options.output = Some(value(args.next())?.into()),
            Some("--mft-reader") => {
                options.reader = match value(args.next())?.to_str() {
                    Some("raw") => Reader::Raw,
                    Some("ioctl") => Reader::Ioctl,
                    _ => return Err(String::from("--mft-reader must be raw or ioctl")),
                };
            }
            _ => return Err(format!("Unknown option {}", flag.to_string_lossy())),
        }
    }
    if options.output.is_some() && options.root.is_none() {
        return Err(String::from("--scan-json requires --scan-root"));
    }
    Ok(options)
}

fn reader_name(reader: &Reader) -> &'static str {
    match reader {
        Reader::Raw => "raw",
        Reader::Ioctl => "ioctl",
    }
}

fn explain_scan_error(error: String) -> String {
    if error.contains("(os error 5)") || error.contains("(os error 1314)") {
        return format!("Run FileHarbor as administrator to read the NTFS volume. {error}");
    }
    error
}

fn write_string(out: &mut impl Write, value: &[u16]) -> io::Result<()> {
    out.write_all(b"\"")?;
    let mut utf8 = [0; 4];
    for unit in char::decode_utf16(value.iter().copied()) {
        match unit {
            Ok('"') => out.write_all(b"\\\"")?,
            Ok('\\') => out.write_all(b"\\\\")?,
            Ok(ch @ '\u{0}'..='\u{1f}') => write!(out, "\\u{:04x}", ch as u32)?,
            Ok(ch) => out.write_all(ch.encode_utf8(&mut utf8).as_bytes())?,
            Err(error) => write!(out, "\\u{:04x}", error.unpaired_surrogate())?,
        }
    }
    out.write_all(b"\"")
}

fn write_size(out: &mut impl Write, size: Option<u64>) -> io::Result<()> {
    match size {
        Some(size) => write!(out, "{size}"),
        None => out.write_all(b"null"),
    }
}

fn write_node(out: &mut impl Write, path: &[u16], node: &Node) -> io::Result<()> {
    out.write_all(br#"{"path":"#)?;
    write_string(out, path)?;
    let kind = if node.directory { "directory" } else { "file" };
    write!(out, r#","kind":"{kind}","size":"#)?;
    write_size(out, node.logical)?;
    out.write_all(br#","allocated":"#)?;
    write_size(out, node.allocated)?;
    write!(
        out,
        r#","files":{},"folders":{},"partial":{},"allocated_partial":{},"hardlink_alias":{}}}"#,
        node.files, node.folders, node.partial, node.allocated_partial, node.hardlink_alias,
    )
}

fn write_tree(out: &mut impl Write, tree: &Tree, reader: &str, elapsed: f64) -> io::Result<()> {
    write!(
        out,
        r#"{{"scanner":"MFT","reader":"{reader}","elapsed_seconds":{elapsed},"errors":{},"skipped":{},"nodes":["#,
        tree.errors, tree.skipped,
    )?;
    if let Some(root) = tree.nodes.first() {
        let mut path = Vec::new();
        let mut pending = vec![(0, root.children.iter())];
        write_node(out, &path, root)?;
        while let Some((parent_len, children)) = pending.last_mut() {
            path.truncate(*parent_len);
            if let Some(&index) = children.next() {
                let node = &tree.nodes[index];
                if !path.is_empty() {
                    path.push(u16::from(b'\\'));
                }
                path.extend_from_slice(&node.name);
                out.write_all(b",")?;
                write_node(out, &path, node)?;
                pending.push((path.len(), node.children.iter()));
            } else {
                pending.pop();
            }
        }
    }
    out.write_all(b"]}\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_preserves_unpaired_surrogates_in_distinct_paths() {
        let mut output = Vec::new();
        write_string(&mut output, &[0xD800, 0xD83D, 0xDE80, 0xDC00, 92, 34, 10]).unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            r#""\ud800🚀\udc00\\\"\u000a""#
        );
    }
}

fn export(root: &Path, output: &Path, reader: Reader) -> Result<(), String> {
    let reader_label = reader_name(&reader);
    let start = Instant::now();
    let tree = scan::scan(root, reader, &AtomicBool::new(false)).map_err(explain_scan_error)?;
    let elapsed = start.elapsed().as_secs_f64();
    let save = || {
        let mut out = BufWriter::new(File::create(output)?);
        write_tree(&mut out, &tree, reader_label, elapsed)?;
        out.flush()
    };
    save().map_err(|error| format!("Could not write {}: {error}", output.display()))
}

fn main() -> std::process::ExitCode {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() == Some(std::ffi::OsStr::new("--shell-action")) {
        return match shell::run_helper(&args.collect::<Vec<_>>()) {
            Ok(code) => std::process::ExitCode::from(code),
            Err(error) => {
                ui::show_error(&error);
                std::process::ExitCode::FAILURE
            }
        };
    }
    let result = dll_search::restrict()
        .and_then(|()| arguments())
        .and_then(|options| {
            if let (Some(root), Some(output)) = (&options.root, &options.output) {
                return export(root, output, options.reader);
            }
            let benchmark = benchmark::Events::from_environment();
            if benchmark.is_some() && options.root.is_none() {
                return Err("Benchmark requires a scan root".into());
            }
            ui::run(options.root, options.reader, benchmark.clone()).map_err(|error| {
                if let Some(benchmark) = benchmark {
                    let _ = benchmark.failure(&error);
                } else {
                    ui::show_error(&error);
                }
                error
            })
        });
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            ui::attach_error_console();
            let _ = writeln!(io::stderr(), "{error}");
            std::process::ExitCode::FAILURE
        }
    }
}
