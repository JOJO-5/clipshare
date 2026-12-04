use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, Metadata},
    io::{self, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};

use serde::{Deserialize, Serialize};

use super::{copy_exact_bytes, send_payload, valid_filename, ACCEPTED, PROGRESS_INTERVAL};

pub(super) const MAGIC: &[u8; 4] = b"CSQ2";
pub(super) const MAX_MANIFEST: usize = 4 * 1024 * 1024;
const MAX_ENTRIES: usize = 16_384;
const MAX_DEPTH: usize = 64;
const MAX_PATH: usize = 4096;

#[derive(Clone, Deserialize, PartialEq, Eq, Serialize)]
pub(super) struct Manifest {
    pub(super) entries: Vec<Entry>,
}

#[derive(Clone, Deserialize, PartialEq, Eq, Serialize)]
pub(super) struct Entry {
    pub(super) path: String,
    #[serde(flatten)]
    pub(super) kind: Kind,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum Kind {
    Directory,
    File { bytes: u64 },
}

#[derive(Clone, Serialize)]
pub(super) struct Summary {
    pub(super) files: usize,
    pub(super) directories: usize,
    pub(super) root_count: usize,
    pub(super) roots: Vec<String>,
}

impl Manifest {
    pub(super) fn validate(&self) -> io::Result<(u64, Summary)> {
        if self.entries.is_empty() || self.entries.len() > MAX_ENTRIES {
            return Err(invalid("批次为空或包含太多文件和文件夹。"));
        }
        let mut names = HashSet::new();
        let mut directories = HashSet::new();
        let mut bytes = 0u64;
        let mut summary = Summary {
            files: 0,
            directories: 0,
            root_count: 0,
            roots: Vec::new(),
        };
        for entry in &self.entries {
            let path = entry.path.as_str();
            if path.len() > MAX_PATH
                || path.split('/').count() > MAX_DEPTH
                || !path.split('/').all(valid_filename)
            {
                return Err(invalid("批次中含有无效的相对路径。"));
            }
            if !names.insert(path.to_lowercase()) {
                return Err(invalid("批次中含有冲突的文件名。"));
            }
            if let Some((parent, _)) = path.rsplit_once('/') {
                if !directories.contains(parent) {
                    return Err(invalid("批次中的文件缺少有效的上级文件夹。"));
                }
            } else {
                summary.root_count += 1;
                if summary.roots.len() < 6 {
                    summary.roots.push(path.to_owned());
                }
            }
            match entry.kind {
                Kind::Directory => {
                    summary.directories += 1;
                    directories.insert(path);
                }
                Kind::File { bytes: size } => {
                    summary.files += 1;
                    bytes = bytes
                        .checked_add(size)
                        .ok_or_else(|| invalid("批次总大小超出范围。"))?;
                }
            }
        }
        Ok((bytes, summary))
    }

    pub(super) fn receive(
        &self,
        stream: &mut TcpStream,
        directory: &Path,
        total: u64,
        report: impl FnMut(u64) -> io::Result<()>,
    ) -> io::Result<PathBuf> {
        fs::create_dir_all(directory)?;
        let staging = tempfile::Builder::new()
            .prefix(".clipshare-")
            .tempdir_in(directory)?;
        stream.write_all(&[ACCEPTED])?;
        let mut progress = BatchProgress::new(report, total);
        for entry in &self.entries {
            let destination = staging.path().join(&entry.path);
            match entry.kind {
                Kind::Directory => fs::create_dir(&destination)?,
                Kind::File { bytes } => {
                    let mut file = File::create_new(&destination)?;
                    copy_exact_bytes(stream, &mut file, bytes, |copied| progress.report(copied))?;
                    file.flush()?;
                    progress.completed += bytes;
                }
            }
        }
        let saved = tempfile::Builder::new()
            .prefix("快传批次-")
            .tempdir_in(directory)?;
        for root in fs::read_dir(staging.path())? {
            let root = root?;
            fs::rename(root.path(), saved.path().join(root.file_name()))?;
        }
        progress.finish()?;
        Ok(saved.keep())
    }
}

pub(super) struct Source {
    pub(super) manifest: Manifest,
    sources: Vec<PathBuf>,
}

impl Source {
    pub(super) fn open(&self, index: usize, bytes: u64) -> io::Result<File> {
        let source = &self.sources[index];
        let metadata = regular_metadata(source)?;
        if !metadata.is_file() || metadata.len() != bytes {
            return Err(invalid(format!("文件在准备后发生变化：{}", self.manifest.entries[index].path)));
        }
        let file = File::open(source)?;
        if file.metadata()?.len() != bytes {
            return Err(invalid(format!("文件在准备后发生变化：{}", self.manifest.entries[index].path)));
        }
        Ok(file)
    }

    pub(super) fn collect(paths: &[PathBuf], cancelled: &AtomicBool) -> io::Result<Self> {
        let mut items = Self {
            manifest: Manifest {
                entries: Vec::new(),
            },
            sources: Vec::new(),
        };
        let mut roots = HashSet::new();
        let mut occurrences = HashMap::<String, usize>::new();
        for path in paths {
            let name = name_of(path)?;
            let metadata = regular_metadata(path)?;
            let attempt = occurrences.entry(name.to_lowercase()).or_default();
            let root = loop {
                let candidate = root_name(name, *attempt, metadata.is_dir());
                *attempt += 1;
                if roots.insert(candidate.to_lowercase()) {
                    break candidate;
                }
            };
            items.add(path, root, metadata, 1, cancelled)?;
        }
        Ok(items)
    }

    fn add(
        &mut self,
        path: &Path,
        name: String,
        metadata: Metadata,
        depth: usize,
        cancelled: &AtomicBool,
    ) -> io::Result<()> {
        if cancelled.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if self.sources.len() == MAX_ENTRIES || depth > MAX_DEPTH || name.len() > MAX_PATH {
            return Err(invalid(
                "该批次的文件数量、目录深度或路径长度超出支持范围。",
            ));
        }
        let kind = if metadata.is_dir() {
            Kind::Directory
        } else {
            Kind::File {
                bytes: metadata.len(),
            }
        };
        self.manifest.entries.push(Entry {
            path: name.clone(),
            kind,
        });
        self.sources.push(path.to_owned());
        if metadata.is_dir() {
            for child in fs::read_dir(path)? {
                let child = child?.path();
                let child_name = format!("{name}/{}", name_of(&child)?);
                self.add(
                    &child,
                    child_name,
                    regular_metadata(&child)?,
                    depth + 1,
                    cancelled,
                )?;
            }
        }
        Ok(())
    }

    pub(super) fn send(
        &self,
        stream: &mut TcpStream,
        total: u64,
        cancelled: &AtomicBool,
        report: impl FnMut(u64) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut progress = BatchProgress::new(report, total);
        for (index, entry) in self.manifest.entries.iter().enumerate() {
            if let Kind::File { bytes } = entry.kind {
                let mut file = self.open(index, bytes)?;
                send_payload(&mut file, stream, bytes, cancelled, |sent| {
                    progress.report(sent)
                })?;
                progress.completed += bytes;
            }
        }
        progress.finish()
    }
}

fn root_name(name: &str, duplicate: usize, directory: bool) -> String {
    if duplicate == 0 {
        return name.to_owned();
    }
    if !directory {
        let path = Path::new(name);
        if let (Some(stem), Some(extension)) = (
            path.file_stem().and_then(|x| x.to_str()),
            path.extension().and_then(|x| x.to_str()),
        ) {
            return format!("{stem} ({duplicate}).{extension}");
        }
    }
    format!("{name} ({duplicate})")
}

fn name_of(path: &Path) -> io::Result<&str> {
    path.file_name()
        .and_then(|part| part.to_str())
        .filter(|name| valid_filename(name))
        .ok_or_else(|| invalid(format!("无法发送此文件或文件夹名称：{}", path.display())))
}

fn regular_metadata(path: &Path) -> io::Result<Metadata> {
    let metadata = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & REPARSE_POINT != 0 {
            return Err(invalid(format!(
                "此批次不支持链接或重解析点：{}",
                path.display()
            )));
        }
    }
    if !metadata.is_file() && !metadata.is_dir() {
        return Err(invalid(format!(
            "此批次只支持普通文件和文件夹：{}",
            path.display()
        )));
    }
    Ok(metadata)
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

struct BatchProgress<F> {
    callback: F,
    total: u64,
    completed: u64,
    updated: Instant,
}

impl<F: FnMut(u64) -> io::Result<()>> BatchProgress<F> {
    fn new(callback: F, total: u64) -> Self {
        Self {
            callback,
            total,
            completed: 0,
            updated: Instant::now(),
        }
    }

    fn report(&mut self, current: u64) -> io::Result<()> {
        let bytes = self.completed + current;
        if bytes < self.total && self.updated.elapsed() >= PROGRESS_INTERVAL {
            (self.callback)(bytes)?;
            self.updated = Instant::now();
        }
        Ok(())
    }

    fn finish(mut self) -> io::Result<()> {
        (self.callback)(self.total)
    }
}
