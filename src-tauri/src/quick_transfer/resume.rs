use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};
use tempfile::{NamedTempFile, TempDir};

use super::{
    auth::Auth,
    batch::{Kind, Manifest, Source},
    copy_exact_bytes, persist_unique, send_payload_from, Offer as LegacyOffer, TransferSummary,
    ACCEPTED, COMPLETE, IO_TIMEOUT, TRANSFER_BUFFER_SIZE,
};

pub(super) const MAGIC: &[u8; 4] = b"CSQ3";
pub(super) const HELLO: &[u8; 4] = b"CS3!";
pub(super) const SESSION_EXPIRED: u8 = 3;
const FILE_READY: u8 = 1;
const FILE_SAVED: u8 = 2;
const FILE_FAILED: u8 = 3;
const VERIFYING: u8 = 4;
const USE_PREFIX: u8 = 5;
const RESTART_FILE: u8 = 6;
const SKIP_FILE: u8 = 7;
const COMMIT_FILE: u8 = 8;
const SOURCE_CHANGED: u8 = 9;
const RETENTION: Duration = Duration::from_secs(30 * 60);
const MAX_SESSIONS: usize = 8;

pub(super) type TransferId = [u8; 16];

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Offer {
    pub(super) id: TransferId,
    pub(super) manifest: Manifest,
    pub(super) single: bool,
    pub(super) resume: bool,
    pub(super) only: Option<usize>,
}

impl Offer {
    pub(super) fn summary(&self) -> io::Result<TransferSummary> {
        let summary = TransferSummary::batch(&self.manifest)?;
        if self.only.is_some_and(|index| self.file(index).is_none())
            || (!self.resume && self.only.is_some())
        {
            return Err(invalid("无效的快传重试文件。"));
        }
        if !self.single {
            return Ok(summary);
        }
        if self.manifest.entries.len() != 1 {
            return Err(invalid("单文件快传的清单格式不正确。"));
        }
        let (name, bytes) = self
            .file(0)
            .ok_or_else(|| invalid("单文件快传缺少文件。"))?;
        Ok(TransferSummary::single(&LegacyOffer {
            name: name.to_owned(),
            bytes,
        }))
    }

    fn file(&self, index: usize) -> Option<(&str, u64)> {
        let entry = self.manifest.entries.get(index)?;
        match entry.kind {
            Kind::File { bytes } => Some((&entry.path, bytes)),
            Kind::Directory => None,
        }
    }

    fn files(&self) -> impl Iterator<Item = (usize, &str, u64)> + '_ {
        (0..self.manifest.entries.len())
            .filter(|index| self.only.is_none_or(|only| *index == only))
            .filter_map(|index| self.file(index).map(|(name, bytes)| (index, name, bytes)))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum FilePhase {
    Pending,
    Verifying,
    Transferring,
    Complete,
    Failed,
}

#[derive(Clone, Serialize)]
pub(super) struct FileProgress {
    pub(super) index: usize,
    pub(super) name: String,
    pub(super) total: u64,
    pub(super) done: u64,
    pub(super) phase: FilePhase,
    pub(super) detail: Option<String>,
}

impl FileProgress {
    fn new(index: usize, name: &str, total: u64) -> Self {
        Self {
            index,
            name: name.to_owned(),
            total,
            done: 0,
            phase: FilePhase::Transferring,
            detail: None,
        }
    }

    fn complete(&mut self) {
        self.done = self.total;
        self.phase = FilePhase::Complete;
        self.detail = None;
    }

    fn fail(&mut self, error: impl ToString) {
        self.phase = FilePhase::Failed;
        self.detail = Some(error.to_string());
    }
}

pub(super) struct Job {
    pub(super) target: super::SendTarget,
    pub(super) offer: Offer,
    pub(super) summary: TransferSummary,
    source: Source,
    pub(super) approved: bool,
    files: BTreeMap<usize, FileProgress>,
}

impl Job {
    pub(super) fn file_states(&self) -> Vec<FileProgress> {
        self.offer
            .files()
            .map(|(index, name, size)| {
                self.files
                    .get(&index)
                    .cloned()
                    .unwrap_or_else(|| FileProgress {
                        phase: FilePhase::Pending,
                        ..FileProgress::new(index, name, size)
                    })
            })
            .collect()
    }

    pub(super) fn new(
        paths: &[PathBuf],
        target: super::SendTarget,
        cancelled: &AtomicBool,
    ) -> io::Result<Self> {
        let source = Source::collect(paths, cancelled)?;
        let mut id = [0; 16];
        SystemRandom::new()
            .fill(&mut id)
            .map_err(|_| io::Error::other("无法生成快传编号。"))?;
        let offer = Offer {
            id,
            single: paths.len() == 1
                && source.manifest.entries.len() == 1
                && matches!(source.manifest.entries[0].kind, Kind::File { .. }),
            manifest: source.manifest.clone(),
            resume: false,
            only: None,
        };
        let summary = offer.summary()?;
        Ok(Self {
            target,
            offer,
            summary,
            source,
            approved: false,
            files: BTreeMap::new(),
        })
    }

    pub(super) fn can_retry(&self, only: Option<usize>) -> bool {
        self.approved
            && if let Some(index) = only {
                self.files
                    .get(&index)
                    .is_some_and(|item| item.phase == FilePhase::Failed)
            } else {
                true
            }
    }

    pub(super) fn current_bytes(&self) -> u64 {
        self.files
            .values()
            .filter(|item| item.phase == FilePhase::Complete)
            .map(|item| item.total)
            .sum()
    }

    #[cfg(test)]
    pub(super) fn send(
        &mut self,
        stream: &mut TcpStream,
        only: Option<usize>,
        cancelled: &AtomicBool,
        report: impl FnMut(u64, &FileProgress),
    ) -> io::Result<bool> {
        self.send_verified(stream, only, cancelled, None, report)
    }

    pub(super) fn send_verified(
        &mut self,
        stream: &mut TcpStream,
        only: Option<usize>,
        cancelled: &AtomicBool,
        auth: Option<&Auth>,
        mut report: impl FnMut(u64, &FileProgress),
    ) -> io::Result<bool> {
        let mut offer = self.offer.clone();
        offer.only = only;
        let mut completed = self.current_bytes();
        for (index, name, size) in offer.files() {
            let previous = self
                .files
                .get(&index)
                .filter(|item| item.phase == FilePhase::Complete)
                .map_or(0, |item| item.total);
            let base = completed - previous;
            let mut file = FileProgress::new(index, name, size);
            let attempt = self.send_file(stream, &mut file, cancelled, auth, |file| {
                report(base + file.done, file)
            });
            if let Err(error) = &attempt {
                file.fail(transport_detail(error));
            }
            if file.phase == FilePhase::Complete {
                completed = base + size;
            }
            report(base + file.done, &file);
            self.files.insert(index, file);
            attempt?;
        }
        expect(stream, COMPLETE)?;
        Ok(self.offer.files().all(|(index, _, _)| {
            self.files
                .get(&index)
                .is_some_and(|status| status.phase == FilePhase::Complete)
        }))
    }

    fn send_file(
        &self,
        stream: &mut TcpStream,
        status: &mut FileProgress,
        cancelled: &AtomicBool,
        auth: Option<&Auth>,
        mut report: impl FnMut(&FileProgress),
    ) -> io::Result<()> {
        match read_status(stream)? {
            FILE_SAVED => {
                status.complete();
                return Ok(());
            }
            FILE_FAILED => {
                status.fail("接收端无法准备此文件。");
                return Ok(());
            }
            FILE_READY => {}
            _ => return Err(invalid("收到无效的文件开始响应。")),
        }
        let offset = read_offset(stream, status.total)?;
        let mut prefix = [0; 32];
        if offset > 0 {
            status.phase = FilePhase::Verifying;
            report(status);
            expect(stream, FILE_READY)?;
            stream.read_exact(&mut prefix)?;
        }
        let mut file = match self.source.open(status.index, status.total) {
            Ok(file) => file,
            Err(error) => {
                stream.write_all(&[SKIP_FILE])?;
                status.fail(error);
                return Ok(());
            }
        };
        let modified = file
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok();
        let use_prefix =
            offset == 0 || hash_prefix(&mut file, offset, stream, Some(cancelled))? == prefix;
        let start = if use_prefix { offset } else { 0 };
        stream.write_all(&[if use_prefix { USE_PREFIX } else { RESTART_FILE }])?;
        status.phase = FilePhase::Transferring;
        status.done = start;
        report(status);
        send_payload_from(
            &mut file,
            stream,
            start,
            status.total - start,
            cancelled,
            |sent| {
                status.done = start + sent;
                report(status);
                Ok(())
            },
        )?;
        let tag = auth.map(|auth| {
            hash_prefix(&mut file, status.total, stream, Some(cancelled))
                .map(|hash| auth.file_tag(status.index, hash))
        }).transpose()?;
        let unchanged = file.metadata().is_ok_and(|metadata| {
            metadata.len() == status.total && metadata.modified().ok() == modified
        });
        stream.write_all(&[if unchanged {
            COMMIT_FILE
        } else {
            SOURCE_CHANGED
        }])?;
        if let Some(tag) = tag.filter(|_| unchanged) {
            stream.write_all(&tag)?;
        }
        match read_status(stream)? {
            FILE_SAVED if unchanged => status.complete(),
            FILE_FAILED if !unchanged => {
                status.done = 0;
                status.fail("发送过程中源文件发生变化。");
            }
            FILE_FAILED => status.fail("接收端无法保存此文件。"),
            _ => return Err(invalid("收到无效的文件保存响应。")),
        }
        Ok(())
    }
}

pub(super) struct Session {
    offer: Offer,
    directory: PathBuf,
    saved: Option<PathBuf>,
    files: BTreeMap<usize, FileProgress>,
    partials: HashMap<usize, NamedTempFile>,
    batch_directory: Option<TempDir>,
    finished: Instant,
    pub(super) logged: bool,
    pub(super) auth_id: Option<[u8; 16]>,
}

impl Session {
    pub(super) fn new(offer: Offer, download: &Path) -> io::Result<Self> {
        fs::create_dir_all(download)?;
        let batch_directory = if offer.single {
            None
        } else {
            let destination = tempfile::Builder::new()
                .prefix("快传批次-")
                .tempdir_in(download)?;
            for entry in &offer.manifest.entries {
                if entry.kind == Kind::Directory {
                    fs::create_dir(destination.path().join(&entry.path))?;
                }
            }
            Some(destination)
        };
        let directory = batch_directory
            .as_ref()
            .map_or(download, TempDir::path)
            .to_owned();
        Ok(Self {
            offer,
            directory,
            saved: None,
            files: BTreeMap::new(),
            partials: HashMap::new(),
            batch_directory,
            finished: Instant::now(),
            logged: false,
            auth_id: None,
        })
    }

    pub(super) fn saved(&self) -> Option<&Path> {
        self.saved.as_deref()
    }

    pub(super) fn counts(&self) -> (u64, usize, usize) {
        self.files
            .values()
            .fold((0, 0, 0), |(bytes, saved, failed), item| match item.phase {
                FilePhase::Complete => (bytes + item.total, saved + 1, failed),
                FilePhase::Failed => (bytes, saved, failed + 1),
                FilePhase::Pending | FilePhase::Verifying | FilePhase::Transferring => {
                    (bytes, saved, failed)
                }
            })
    }

    pub(super) fn complete(&self) -> bool {
        self.offer.files().all(|(index, _, _)| {
            self.files
                .get(&index)
                .is_some_and(|status| status.phase == FilePhase::Complete)
        })
    }

    #[cfg(test)]
    pub(super) fn receive(
        &mut self,
        stream: &mut TcpStream,
        offer: &Offer,
        report: impl FnMut(u64, usize, usize, &FileProgress),
    ) -> io::Result<()> {
        self.receive_verified(stream, offer, None, report)
    }

    pub(super) fn receive_verified(
        &mut self,
        stream: &mut TcpStream,
        offer: &Offer,
        auth: Option<&Auth>,
        mut report: impl FnMut(u64, usize, usize, &FileProgress),
    ) -> io::Result<()> {
        stream.write_all(&[ACCEPTED])?;
        let (mut completed, mut saved, mut failed) = self.counts();
        for (index, name, size) in offer.files() {
            if self
                .files
                .get(&index)
                .is_some_and(|item| item.phase == FilePhase::Complete)
            {
                stream.write_all(&[FILE_SAVED])?;
                continue;
            }
            if self
                .files
                .get(&index)
                .is_some_and(|item| item.phase == FilePhase::Failed)
            {
                failed -= 1;
            }
            let mut file = FileProgress::new(index, name, size);
            let result = self.receive_file(stream, &mut file, auth, |file| {
                report(completed + file.done, saved, failed, file)
            });
            if let Err(error) = &result {
                if file.phase != FilePhase::Complete {
                    file.fail(transport_detail(error));
                }
            }
            if file.phase == FilePhase::Complete {
                completed += size;
                saved += 1;
                report(completed, saved, failed, &file);
            } else {
                failed += 1;
                report(completed + file.done, saved, failed, &file);
            }
            self.files.insert(index, file);
            result?;
        }
        if self.complete() {
            self.keep_batch();
        }
        stream.write_all(&[COMPLETE])
    }

    fn keep_batch(&mut self) {
        if let Some(directory) = self.batch_directory.take() {
            self.saved = Some(directory.keep());
        }
    }

    fn receive_file(
        &mut self,
        stream: &mut TcpStream,
        status: &mut FileProgress,
        auth: Option<&Auth>,
        mut report: impl FnMut(&FileProgress),
    ) -> io::Result<()> {
        let part = match self.partials.entry(status.index) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                match NamedTempFile::new_in(&self.directory) {
                    Ok(file) => entry.insert(file),
                    Err(error) => {
                        stream.write_all(&[FILE_FAILED])?;
                        status.fail(error);
                        return Ok(());
                    }
                }
            }
        };
        let file = part.as_file_mut();
        let offset = file.metadata()?.len().min(status.total);
        stream.write_all(&[FILE_READY])?;
        stream.write_all(&offset.to_be_bytes())?;
        if offset > 0 {
            status.phase = FilePhase::Verifying;
            report(status);
            let hash = hash_prefix(file, offset, stream, None)?;
            stream.write_all(&[FILE_READY])?;
            stream.write_all(&hash)?;
        }
        let start = match read_status(stream)? {
            USE_PREFIX => offset,
            RESTART_FILE => 0,
            SKIP_FILE => {
                status.done = offset;
                status.fail("发送端无法读取文件，可稍后重试。");
                return Ok(());
            }
            _ => return Err(invalid("收到无效的文件续传指令。")),
        };
        file.set_len(start)?;
        file.seek(SeekFrom::Start(start))?;
        status.phase = FilePhase::Transferring;
        status.done = start;
        report(status);
        copy_exact_bytes(stream, file, status.total - start, |copied| {
            status.done = start + copied;
            report(status);
            Ok(())
        })?;
        match read_status(stream)? {
            COMMIT_FILE => {}
            SOURCE_CHANGED => {
                self.partials.remove(&status.index);
                status.done = 0;
                status.fail("发送过程中源文件发生变化。");
                stream.write_all(&[FILE_FAILED])?;
                return Ok(());
            }
            _ => return Err(invalid("收到无效的文件结束指令。")),
        }
        file.flush()?;
        if let Some(auth) = auth {
            let mut tag = [0; super::auth::TAG_SIZE];
            stream.read_exact(&mut tag)?;
            let hash = hash_prefix(file, status.total, stream, None)?;
            if auth.verify_file(status.index, hash, &tag).is_err() {
                self.partials.remove(&status.index);
                status.done = 0;
                status.fail("文件验证失败，未保存该文件。");
                stream.write_all(&[FILE_FAILED])?;
                return Ok(());
            }
        }
        let part = self.partials.remove(&status.index).expect("file is staged");
        let saved = if self.offer.single {
            persist_unique(part, &self.directory, &status.name)
        } else {
            let path = self.directory.join(&status.name);
            part.persist_noclobber(&path)
                .map(|_| path)
                .map_err(|error| error.error)
        };
        match saved {
            Ok(path) => {
                if self.offer.single {
                    self.saved = Some(path);
                } else {
                    self.keep_batch();
                }
                status.complete();
                stream.write_all(&[FILE_SAVED])
            }
            Err(error) => {
                status.done = 0;
                status.fail(error);
                stream.write_all(&[FILE_FAILED])
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Sessions(VecDeque<(String, Session)>);

impl Sessions {
    pub(super) fn prune(&mut self) {
        self.0
            .retain(|(_, session)| session.finished.elapsed() < RETENTION);
    }

    pub(super) fn take(&mut self, peer: &str, offer: &Offer, auth_id: Option<[u8; 16]>) -> Option<Session> {
        self.prune();
        let index = self.0.iter().position(|(host, session)| {
            host == peer
                && session.auth_id == auth_id
                && session.offer.id == offer.id
                && session.offer.single == offer.single
                && session.offer.manifest == offer.manifest
        })?;
        self.0.remove(index).map(|(_, session)| session)
    }

    pub(super) fn store(&mut self, peer: String, mut session: Session) {
        self.prune();
        session.finished = Instant::now();
        if self.0.len() >= MAX_SESSIONS {
            let index = self
                .0
                .iter()
                .position(|(_, session)| session.complete())
                .unwrap_or(0);
            self.0.remove(index);
        }
        self.0.push_back((peer, session));
    }
}

fn read_offset(stream: &mut TcpStream, size: u64) -> io::Result<u64> {
    let mut bytes = [0; 8];
    stream.read_exact(&mut bytes)?;
    let offset = u64::from_be_bytes(bytes);
    if offset > size {
        return Err(invalid("接收端返回了无效的续传位置。"));
    }
    Ok(offset)
}

fn hash_prefix(
    file: &mut File,
    mut remaining: u64,
    stream: &mut TcpStream,
    cancelled: Option<&AtomicBool>,
) -> io::Result<[u8; 32]> {
    file.seek(SeekFrom::Start(0))?;
    let mut hash = digest::Context::new(&digest::SHA256);
    let mut buffer = vec![0; TRANSFER_BUFFER_SIZE];
    let mut updated = Instant::now();
    while remaining > 0 {
        if cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let take = remaining.min(buffer.len() as u64) as usize;
        file.read_exact(&mut buffer[..take])?;
        hash.update(&buffer[..take]);
        remaining -= take as u64;
        if updated.elapsed() >= IO_TIMEOUT / 4 {
            stream.write_all(&[VERIFYING])?;
            updated = Instant::now();
        }
    }
    let mut result = [0; 32];
    result.copy_from_slice(hash.finish().as_ref());
    Ok(result)
}

pub(super) fn read_status(stream: &mut TcpStream) -> io::Result<u8> {
    loop {
        let mut status = [0];
        stream.read_exact(&mut status)?;
        if status[0] != VERIFYING {
            return Ok(status[0]);
        }
    }
}

fn expect(stream: &mut TcpStream, expected: u8) -> io::Result<()> {
    if read_status(stream)? != expected {
        return Err(invalid("收到非预期的快传响应。"));
    }
    Ok(())
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

pub(super) fn reconnectable(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::UnexpectedEof
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionRefused
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::TimedOut
            | io::ErrorKind::WouldBlock
            | io::ErrorKind::NotConnected
    )
}

fn transport_detail(error: &io::Error) -> String {
    if reconnectable(error) {
        "连接中断，可继续传输。".into()
    } else {
        error.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        net::{Shutdown, TcpListener},
        thread,
    };

    fn target(listener: &TcpListener) -> super::super::SendTarget {
        let addr = listener.local_addr().unwrap();
        super::super::SendTarget {
            ip: addr.ip().to_string(),
            port: addr.port(),
        }
    }

    fn stream_to(target: &super::super::SendTarget) -> TcpStream {
        let stream = TcpStream::connect((&*target.ip, target.port)).unwrap();
        super::super::configure(&stream).unwrap();
        stream
    }

    #[test]
    fn a_cut_connection_preserves_completed_files_and_resumes_the_verified_prefix() {
        let source = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let first = source.path().join("a.txt");
        let second = source.path().join("b.bin");
        let payload: Vec<_> = (0..TRANSFER_BUFFER_SIZE * 2 + 77)
            .map(|i| (i % 251) as u8)
            .collect();
        fs::write(&first, b"first").unwrap();
        fs::write(&second, &payload).unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let target = target(&listener);
        let cancelled = AtomicBool::new(false);
        let mut job = Job::new(&[first, second], target, &cancelled).unwrap();
        let initial = job.offer.clone();
        let mut resumed = initial.clone();
        resumed.resume = true;
        let download = output.path().to_path_buf();
        let receive = thread::spawn(move || {
            let mut session = Session::new(initial.clone(), &download).unwrap();
            let (mut stream, _) = listener.accept().unwrap();
            super::super::configure(&stream).unwrap();
            assert!(session
                .receive(&mut stream, &initial, |_, _, _, _| {})
                .is_err());
            let folder = session.saved().unwrap().to_path_buf();
            assert_eq!(fs::read(folder.join("a.txt")).unwrap(), b"first");
            assert_eq!(
                session.partials[&1].as_file().metadata().unwrap().len(),
                TRANSFER_BUFFER_SIZE as u64
            );
            assert!(!folder.join("b.bin").exists());
            let (mut stream, _) = listener.accept().unwrap();
            super::super::configure(&stream).unwrap();
            session
                .receive(&mut stream, &resumed, |_, _, _, _| {})
                .unwrap();
            assert!(session.complete());
            folder
        });

        let mut stream = stream_to(&job.target);
        expect(&mut stream, ACCEPTED).unwrap();
        expect(&mut stream, FILE_READY).unwrap();
        assert_eq!(read_offset(&mut stream, 5).unwrap(), 0);
        stream.write_all(&[USE_PREFIX]).unwrap();
        stream.write_all(b"first").unwrap();
        stream.write_all(&[COMMIT_FILE]).unwrap();
        expect(&mut stream, FILE_SAVED).unwrap();
        expect(&mut stream, FILE_READY).unwrap();
        assert_eq!(read_offset(&mut stream, payload.len() as u64).unwrap(), 0);
        stream.write_all(&[USE_PREFIX]).unwrap();
        stream
            .write_all(&payload[..TRANSFER_BUFFER_SIZE + 17])
            .unwrap();
        let _ = stream.shutdown(Shutdown::Both);
        drop(stream);

        let mut stream = stream_to(&job.target);
        expect(&mut stream, ACCEPTED).unwrap();
        let mut offsets = Vec::new();
        assert!(job
            .send(&mut stream, None, &cancelled, |_, file| {
                if file.index == 1 && file.phase == FilePhase::Transferring {
                    offsets.push(file.done);
                }
            })
            .unwrap());
        assert_eq!(offsets.first(), Some(&(TRANSFER_BUFFER_SIZE as u64)));
        let saved = receive.join().unwrap();
        assert_eq!(fs::read(saved.join("b.bin")).unwrap(), payload);
        assert_eq!(fs::read_dir(saved).unwrap().count(), 2);
    }

    #[test]
    fn retrying_a_failed_file_preserves_the_already_saved_file() {
        let source = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let first = source.path().join("sent.txt");
        let second = source.path().join("missing.txt");
        fs::write(&first, b"abc").unwrap();
        fs::write(&second, b"xyz").unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let cancelled = AtomicBool::new(false);
        let mut job = Job::new(&[first, second.clone()], target(&listener), &cancelled).unwrap();
        fs::remove_file(&second).unwrap();
        let initial = job.offer.clone();
        let mut retry = initial.clone();
        retry.resume = true;
        retry.only = Some(1);
        let receive = thread::spawn(move || {
            let mut session = Session::new(initial.clone(), output.path()).unwrap();
            let (mut stream, _) = listener.accept().unwrap();
            session
                .receive(&mut stream, &initial, |_, _, _, _| {})
                .unwrap();
            assert_eq!(session.counts(), (3, 1, 1));
            let saved = session.saved().unwrap().join("sent.txt");
            fs::write(&saved, b"user opened and saved this file").unwrap();
            let (mut stream, _) = listener.accept().unwrap();
            session
                .receive(&mut stream, &retry, |_, _, _, _| {})
                .unwrap();
            assert!(session.complete());
            assert_eq!(fs::read(saved).unwrap(), b"user opened and saved this file");
            assert_eq!(
                fs::read(session.saved().unwrap().join("missing.txt")).unwrap(),
                b"xyz"
            );
        });
        let mut stream = stream_to(&job.target);
        expect(&mut stream, ACCEPTED).unwrap();
        job.approved = true;
        assert!(!job.send(&mut stream, None, &cancelled, |_, _| {}).unwrap());
        assert!(job.can_retry(Some(1)));
        assert!(!job.can_retry(Some(0)));
        fs::write(&second, b"xyz").unwrap();
        let mut stream = stream_to(&job.target);
        expect(&mut stream, ACCEPTED).unwrap();
        let mut indices = Vec::new();
        assert!(job
            .send(&mut stream, Some(1), &cancelled, |_, file| indices
                .push(file.index))
            .unwrap());
        assert!(indices.iter().all(|index| *index == 1));
        receive.join().unwrap();
    }

    #[test]
    fn mismatched_prefix_restarts_the_file_instead_of_combining_different_bytes() {
        let source = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let path = source.path().join("report.txt");
        fs::write(&path, b"new report").unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let cancelled = AtomicBool::new(false);
        let mut job = Job::new(&[path], target(&listener), &cancelled).unwrap();
        let mut offer = job.offer.clone();
        offer.resume = true;
        let receive = thread::spawn(move || {
            let mut session = Session::new(offer.clone(), output.path()).unwrap();
            let mut part = NamedTempFile::new_in(output.path()).unwrap();
            part.write_all(b"old").unwrap();
            session.partials.insert(0, part);
            let (mut stream, _) = listener.accept().unwrap();
            session
                .receive(&mut stream, &offer, |_, _, _, _| {})
                .unwrap();
            assert_eq!(fs::read(session.saved().unwrap()).unwrap(), b"new report");
        });
        let mut stream = stream_to(&job.target);
        expect(&mut stream, ACCEPTED).unwrap();
        let mut offsets = Vec::new();
        assert!(job
            .send(&mut stream, None, &cancelled, |_, file| offsets
                .push(file.done))
            .unwrap());
        assert_eq!(offsets.first(), Some(&0));
        receive.join().unwrap();
    }
}
