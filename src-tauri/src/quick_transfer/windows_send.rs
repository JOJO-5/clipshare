use std::{
    fs::File,
    io,
    mem::size_of_val,
    net::{Shutdown, TcpStream},
    os::windows::io::{AsRawHandle, AsRawSocket, FromRawHandle, OwnedHandle},
    ptr,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use windows::{
    core::PCWSTR,
    Win32::{
        Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
        Networking::WinSock::{
            WSAGetLastError, WSAGetOverlappedResult, WSAIoctl, LPFN_TRANSMITFILE,
            SIO_GET_EXTENSION_FUNCTION_POINTER, SOCKET, WSAENOBUFS, WSAENOPROTOOPT, WSAEOPNOTSUPP,
            WSAID_TRANSMITFILE, WSA_IO_PENDING,
        },
        System::{
            Threading::{CreateEventW, ResetEvent, WaitForSingleObject},
            IO::{CancelIoEx, OVERLAPPED, OVERLAPPED_0, OVERLAPPED_0_0},
        },
    },
};

use super::{IO_TIMEOUT, PROGRESS_INTERVAL, TRANSFER_BUFFER_SIZE};

const MIN_FILE_SIZE: u64 = 8 * 1024 * 1024;
const MIN_BATCH: u32 = TRANSFER_BUFFER_SIZE as u32;
const MAX_BATCH: u32 = 1024 * 1024;
const POLL_INTERVAL: Duration = Duration::from_millis(100);

pub(super) fn try_send(
    file: &File,
    stream: &TcpStream,
    start: u64,
    total: u64,
    cancelled: &AtomicBool,
    report: &mut impl FnMut(u64) -> io::Result<()>,
) -> io::Result<bool> {
    if total < MIN_FILE_SIZE {
        return Ok(false);
    }
    let Some(sender) = NativeSender::new(file, stream, cancelled) else {
        return Ok(false);
    };

    let mut sent = 0;
    let mut batch = MIN_BATCH;
    let mut reported = Instant::now();
    while sent < total {
        let bytes = (total - sent).min(u64::from(batch)) as u32;
        let started = Instant::now();
        if !sender.send_chunk(start + sent, bytes)? {
            // The stream can only be retried from the beginning before the first byte.
            if sent == 0 {
                return Ok(false);
            }
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "TransmitFile unavailable",
            ));
        }
        sent += u64::from(bytes);
        if sent == total || reported.elapsed() >= PROGRESS_INTERVAL {
            report(sent)?;
            reported = Instant::now();
        }
        let elapsed = started.elapsed();
        if elapsed < PROGRESS_INTERVAL / 3 {
            batch = (batch * 2).min(MAX_BATCH);
        } else if elapsed > PROGRESS_INTERVAL {
            batch = (batch / 2).max(MIN_BATCH);
        }
    }
    Ok(true)
}

struct NativeSender<'a> {
    file: &'a File,
    stream: &'a TcpStream,
    cancelled: &'a AtomicBool,
    socket: SOCKET,
    transmit: LPFN_TRANSMITFILE,
    event: OwnedHandle,
    timeout: Duration,
}

impl<'a> NativeSender<'a> {
    fn new(file: &'a File, stream: &'a TcpStream, cancelled: &'a AtomicBool) -> Option<Self> {
        let socket = SOCKET(stream.as_raw_socket() as usize);
        let mut transmit: LPFN_TRANSMITFILE = None;
        let mut returned = 0;
        // Query the provider for this connected socket instead of assuming it supports the extension.
        let status = unsafe {
            WSAIoctl(
                socket,
                SIO_GET_EXTENSION_FUNCTION_POINTER,
                Some(ptr::from_ref(&WSAID_TRANSMITFILE).cast()),
                size_of_val(&WSAID_TRANSMITFILE) as u32,
                Some(ptr::from_mut(&mut transmit).cast()),
                size_of_val(&transmit) as u32,
                &mut returned,
                None,
                None,
            )
        };
        if status != 0 || returned as usize != size_of_val(&transmit) || transmit.is_none() {
            return None;
        }
        // Winsock and the completion query share this manual-reset event.
        let event = unsafe { CreateEventW(None, true, false, PCWSTR::null()).ok()? };
        let event = unsafe { OwnedHandle::from_raw_handle(event.0) };
        Some(Self {
            file,
            stream,
            cancelled,
            socket,
            transmit,
            event,
            timeout: IO_TIMEOUT,
        })
    }

    fn send_chunk(&self, offset: u64, bytes: u32) -> io::Result<bool> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let Some(transmit) = self.transmit else {
            return Ok(false);
        };
        let event = HANDLE(self.event.as_raw_handle());
        // There is at most one operation outstanding on this event.
        unsafe { ResetEvent(event) }.map_err(io::Error::other)?;
        let mut operation = OVERLAPPED {
            Anonymous: OVERLAPPED_0 {
                Anonymous: OVERLAPPED_0_0 {
                    Offset: offset as u32,
                    OffsetHigh: (offset >> 32) as u32,
                },
            },
            hEvent: event,
            ..Default::default()
        };
        let operation = ptr::from_mut(&mut operation);
        // The operation, event, socket and file all remain live until completion is collected.
        let completed = unsafe {
            transmit(
                self.socket,
                HANDLE(self.file.as_raw_handle()),
                bytes,
                0,
                operation,
                ptr::null(),
                0,
            )
        };
        if !completed.as_bool() {
            match unsafe { WSAGetLastError() } {
                WSA_IO_PENDING => {
                    if let Err(error) = self.wait(event) {
                        // Cancellation is asynchronous. Drain before reusing or releasing the operation.
                        let _ = unsafe { CancelIoEx(HANDLE(self.socket.0 as _), Some(operation)) };
                        let _ = self.stream.shutdown(Shutdown::Both);
                        let _ = self.finish(operation);
                        return Err(error);
                    }
                }
                WSAEOPNOTSUPP | WSAENOPROTOOPT | WSAENOBUFS => return Ok(false),
                error => return Err(io::Error::from_raw_os_error(error.0)),
            }
        }
        if self.finish(operation)? != bytes {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Incomplete file send",
            ));
        }
        Ok(true)
    }

    fn wait(&self, event: HANDLE) -> io::Result<()> {
        let deadline = Instant::now() + self.timeout;
        loop {
            if self.cancelled.load(Ordering::Acquire) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let millis = remaining.min(POLL_INTERVAL).as_millis().max(1) as u32;
            match unsafe { WaitForSingleObject(event, millis) } {
                WAIT_OBJECT_0 => return Ok(()),
                WAIT_TIMEOUT => {}
                _ => return Err(io::Error::last_os_error()),
            }
        }
    }

    fn finish(&self, operation: *const OVERLAPPED) -> io::Result<u32> {
        let (mut bytes, mut flags) = (0, 0);
        // The caller keeps this event-backed operation alive and waits even after cancellation.
        unsafe { WSAGetOverlappedResult(self.socket, operation, &mut bytes, true, &mut flags) }
            .map_err(io::Error::other)?;
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Seek, SeekFrom, Write},
        net::TcpListener,
        thread,
    };

    fn sockets() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let sender = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (receiver, _) = listener.accept().unwrap();
        receiver.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
        (sender, receiver)
    }

    #[test]
    fn native_send_preserves_file_bytes_across_batches_from_a_resume_offset() {
        let (sender, mut receiver) = sockets();
        let mut file = tempfile::tempfile().unwrap();
        let start = TRANSFER_BUFFER_SIZE + 13;
        let size = MIN_FILE_SIZE as usize + 17;
        let mut seed = 0xf896_352au32;
        let source: Vec<_> = (0..start + size)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                seed as u8
            })
            .collect();
        file.write_all(&source).unwrap();
        file.seek(SeekFrom::Start(0)).unwrap();
        let received = thread::spawn(move || {
            let mut bytes = vec![0; size];
            receiver.read_exact(&mut bytes).unwrap();
            bytes
        });

        let cancelled = AtomicBool::new(false);
        let mut progress = Vec::new();
        let used_native = try_send(&file, &sender, start as u64, size as u64, &cancelled, &mut |bytes| {
            progress.push(bytes);
            Ok(())
        })
        .unwrap();
        assert!(used_native);
        assert_eq!(received.join().unwrap(), source[start..]);
        assert_eq!(progress.last(), Some(&(size as u64)));
        assert!(progress.windows(2).all(|pair| pair[0] < pair[1]));
    }

    fn stalled_send(timeout: Duration, cancel: bool) -> io::ErrorKind {
        let (stream, _idle_receiver) = sockets();
        let file = tempfile::tempfile().unwrap();
        let size = 32 * 1024 * 1024;
        file.set_len(size.into()).unwrap();
        let cancelled = AtomicBool::new(false);
        let mut sender = NativeSender::new(&file, &stream, &cancelled).unwrap();
        sender.timeout = timeout;

        thread::scope(|scope| {
            if cancel {
                scope.spawn(|| {
                    thread::sleep(Duration::from_millis(150));
                    cancelled.store(true, Ordering::Release);
                });
            }
            sender.send_chunk(0, size).unwrap_err().kind()
        })
    }

    #[test]
    fn cancellation_interrupts_a_stalled_native_send() {
        assert_eq!(
            stalled_send(Duration::from_secs(3), true),
            io::ErrorKind::Interrupted
        );
    }

    #[test]
    fn a_stalled_native_send_times_out() {
        assert_eq!(
            stalled_send(Duration::from_millis(150), false),
            io::ErrorKind::TimedOut
        );
    }
}
