use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{ErrorKind, Result as IoResult};
use std::time::Instant;

use crate::clipboard::{clipboard_stamp, ClipboardStamp};
use crate::config::SendTarget;

use super::manual::{deliver_frames, Delivery, DeliveryState, SendFrame};
use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum PushPhase {
    Connecting,
    Connected,
    Reconnecting,
}

#[derive(Clone, Serialize)]
pub(crate) struct PushPeerSnapshot {
    target: SendTarget,
    phase: PushPhase,
    delivered: u64,
    detail: Option<String>,
}

pub(crate) struct PushBatch {
    frames: Vec<SendFrame>,
    fingerprint: u64,
    on_delivery: Box<dyn Fn(&[SendFrame], &Delivery) + Send + Sync>,
}

impl PushBatch {
    pub fn new(
        frames: Vec<SendFrame>,
        on_delivery: impl Fn(&[SendFrame], &Delivery) + Send + Sync + 'static,
    ) -> Self {
        let mut hasher = DefaultHasher::new();
        frames.len().hash(&mut hasher);
        for frame in &frames {
            frame.kind.hash(&mut hasher);
            frame.data.hash(&mut hasher);
        }
        Self {
            frames,
            fingerprint: hasher.finish(),
            on_delivery: Box::new(on_delivery),
        }
    }
}

const REPEATED_COPY_WINDOW: Duration = Duration::from_secs(3);

struct Link {
    snapshot: PushPeerSnapshot,
    generation: u64,
    baseline: ClipboardStamp,
    socket: Option<TcpStream>,
    pending: Option<Arc<PushBatch>>,
    sending_fingerprint: Option<u64>,
    last_delivery: Option<(u64, Instant)>,
    stopped: bool,
}

impl Link {
    fn is_repeated_copy(&self, fingerprint: u64) -> bool {
        // Compare against the latest outstanding copy before checking the last delivery.
        if let Some(pending) = &self.pending {
            return pending.fingerprint == fingerprint;
        }
        if let Some(sending) = self.sending_fingerprint {
            return sending == fingerprint;
        }
        self.last_delivery.is_some_and(|(delivered, at)| {
            delivered == fingerprint && at.elapsed() < REPEATED_COPY_WINDOW
        })
    }
}

pub(crate) struct PushPeer {
    link: Mutex<Link>,
    retry: Condvar,
    changed: Arc<dyn Fn() + Send + Sync>,
}

impl PushPeer {
    #[cfg(test)]
    pub fn start(target: SendTarget, changed: Arc<dyn Fn() + Send + Sync>) -> Arc<Self> {
        Self::start_with_pair(target, changed, None)
    }

    pub fn start_with_pair(
        target: SendTarget,
        changed: Arc<dyn Fn() + Send + Sync>,
        paired: Option<crate::config::PairedReceiver>,
    ) -> Arc<Self> {
        let peer = Arc::new(Self {
            link: Mutex::new(Link {
                snapshot: PushPeerSnapshot {
                    target: target.clone(),
                    phase: PushPhase::Connecting,
                    delivered: 0,
                    detail: None,
                },
                generation: 0,
                baseline: ClipboardStamp::default(),
                socket: None,
                pending: None,
                sending_fingerprint: None,
                last_delivery: None,
                stopped: false,
            }),
            retry: Condvar::new(),
            changed,
        });
        let worker = Arc::clone(&peer);
        thread::spawn(move || worker.run(&target, paired.as_ref()));
        peer
    }

    pub fn snapshot(&self) -> PushPeerSnapshot {
        self.link.lock().unwrap().snapshot.clone()
    }

    pub fn connected_generation(&self, stamp: ClipboardStamp) -> Option<u64> {
        let link = self.link.lock().unwrap();
        (!link.stopped && link.snapshot.phase == PushPhase::Connected && link.baseline != stamp)
            .then_some(link.generation)
    }

    pub fn enqueue(&self, generation: u64, batch: Arc<PushBatch>) {
        let mut link = self.link.lock().unwrap();
        if !link.stopped
            && link.snapshot.phase == PushPhase::Connected
            && link.generation == generation
            && !link.is_repeated_copy(batch.fingerprint)
        {
            link.pending = Some(batch);
        }
    }

    pub fn clear_pending(&self) {
        self.link.lock().unwrap().pending = None;
    }

    pub fn stop(&self) {
        let mut link = self.link.lock().unwrap();
        link.stopped = true;
        link.pending = None;
        if let Some(socket) = link.socket.take() {
            let _ = socket.shutdown(Shutdown::Both);
        }
        self.retry.notify_one();
    }

    fn run(&self, target: &SendTarget, paired: Option<&crate::config::PairedReceiver>) {
        let mut retry_delay = Duration::from_secs(1);
        let mut generation = 0;
        while !self.link.lock().unwrap().stopped {
            let error = self.open(target, paired).err();
            let protocol_error = error
                .as_ref()
                .is_some_and(|error| error.kind() == ErrorKind::InvalidData);
            let detail = error.map(|error| match error.kind() {
                ErrorKind::InvalidData => format!("接收端协议异常。{error}"),
                ErrorKind::ConnectionRefused => "目标拒绝连接，请确认接收端已开始监听。".into(),
                ErrorKind::UnexpectedEof
                | ErrorKind::ConnectionReset
                | ErrorKind::ConnectionAborted => "连接已关闭，正在重试。".into(),
                _ => format!("连接失败。{error}"),
            });
            let mut link = self.link.lock().unwrap();
            link.socket = None;
            link.pending = None;
            if link.stopped {
                return;
            }
            if link.generation != generation {
                generation = link.generation;
                if !protocol_error {
                    retry_delay = Duration::from_secs(1);
                }
            }
            let changed = link.snapshot.phase != PushPhase::Reconnecting
                || detail
                    .as_ref()
                    .is_some_and(|detail| link.snapshot.detail.as_ref() != Some(detail));
            link.snapshot.phase = PushPhase::Reconnecting;
            if detail.is_some() {
                link.snapshot.detail = detail;
            }
            drop(link);
            if changed {
                (self.changed)();
            }
            let retry_limit = Duration::from_secs(if protocol_error { 15 } else { 5 });
            retry_delay = retry_delay.min(retry_limit);
            let link = self.link.lock().unwrap();
            drop(
                self.retry
                    .wait_timeout_while(link, retry_delay, |link| !link.stopped)
                    .unwrap(),
            );
            retry_delay = (retry_delay * 2).min(retry_limit);
        }
    }

    fn open(&self, target: &SendTarget, paired: Option<&crate::config::PairedReceiver>) -> IoResult<()> {
        if let Some(paired) = paired {
            crate::nearby::pairing::verify_address(&target.ip, target.port, paired)?;
        }
        let mut stream = NetworkManager::connect_with_timeout(&target.ip, target.port)?;
        NetworkManager::configure_connected_stream(&stream)?;
        {
            let mut link = self.link.lock().unwrap();
            if link.stopped {
                return Ok(());
            }
            link.socket = Some(stream.try_clone()?);
        }
        NetworkManager::wait_for_protocol_ack(&mut stream)?;
        let baseline = clipboard_stamp();
        {
            let mut link = self.link.lock().unwrap();
            if link.stopped {
                return Ok(());
            }
            link.baseline = baseline;
            link.generation += 1;
            link.snapshot.phase = PushPhase::Connected;
            link.snapshot.detail = None;
        }
        (self.changed)();
        self.exchange(target, &mut stream)
    }

    fn exchange(&self, target: &SendTarget, stream: &mut TcpStream) -> IoResult<()> {
        let mut sequence = 0;
        let mut last_seen = Instant::now();
        let mut last_heartbeat = last_seen;
        loop {
            let batch = {
                let mut link = self.link.lock().unwrap();
                if link.stopped {
                    return Ok(());
                }
                let batch = link.pending.take();
                link.sending_fingerprint = batch.as_ref().map(|batch| batch.fingerprint);
                batch
            };
            if let Some(batch) = batch {
                let delivery =
                    deliver_frames(target.clone(), stream, &batch.frames, 0, &mut sequence);
                let sent = delivery.state == DeliveryState::Sent;
                {
                    let mut link = self.link.lock().unwrap();
                    if link.stopped {
                        return Ok(());
                    }
                    link.sending_fingerprint = None;
                    link.snapshot.detail = delivery.detail.clone();
                    if sent {
                        link.snapshot.delivered += 1;
                        link.last_delivery = Some((batch.fingerprint, Instant::now()));
                    } else if delivery.reconnect {
                        link.snapshot.phase = PushPhase::Reconnecting;
                    }
                }
                (batch.on_delivery)(&batch.frames, &delivery);
                (self.changed)();
                if delivery.reconnect {
                    return Ok(());
                }
                last_seen = Instant::now();
            }
            if last_heartbeat.elapsed() >= HEARTBEAT_INTERVAL {
                NetworkManager::write_control_frame(stream, TYPE_HEARTBEAT, 0)?;
                last_heartbeat = Instant::now();
            }
            if idle_input_ready(stream)? {
                stream.set_read_timeout(Some(HEARTBEAT_TIMEOUT))?;
                let header = MessageHeader::from_reader(stream)?;
                if header.data_len != 0
                    || !matches!(header.msg_type, TYPE_HEARTBEAT | TYPE_ACK | TYPE_NACK)
                {
                    return Err(std::io::Error::new(
                        ErrorKind::InvalidData,
                        format!(
                            "目标返回了自动推送不支持的消息（类型 0x{:02X}，{} 字节）。请确认目标已开启「多设备接收」。",
                            header.msg_type, header.data_len
                        ),
                    ));
                }
                last_seen = Instant::now();
            } else if last_seen.elapsed() >= HEARTBEAT_TIMEOUT {
                return Err(std::io::Error::new(
                    ErrorKind::TimedOut,
                    "等待接收端心跳超时。",
                ));
            } else {
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

fn idle_input_ready(stream: &TcpStream) -> IoResult<bool> {
    // Windows sockets may become unreliable after a blocking read times out.
    // Only probe readiness here and restore blocking mode before doing real I/O.
    stream.set_nonblocking(true)?;
    let result = stream.peek(&mut [0]);
    stream.set_nonblocking(false)?;
    match result {
        Ok(0) => Err(ErrorKind::UnexpectedEof.into()),
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::WouldBlock => Ok(false),
        Err(error) => Err(error),
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::sync::mpsc::{channel, RecvTimeoutError};

    use super::*;

    fn wait_for(predicate: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(4);
        while !predicate() {
            assert!(Instant::now() < deadline, "push status did not change");
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn port() -> u16 {
        TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    fn peer(port: u16) -> Arc<PushPeer> {
        PushPeer::start(
            SendTarget {
                ip: "127.0.0.1".into(),
                port,
            },
            Arc::new(|| {}),
        )
    }

    fn batch(text: &[u8]) -> Arc<PushBatch> {
        Arc::new(PushBatch::new(
            vec![SendFrame {
                kind: TYPE_TEXT,
                data: text.to_vec(),
            }],
            |_, _| {},
        ))
    }

    #[test]
    fn idle_push_keeps_the_connection_read_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let sender = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (_receiver, _) = listener.accept().unwrap();
        sender.set_read_timeout(Some(HEARTBEAT_TIMEOUT)).unwrap();

        assert!(!idle_input_ready(&sender).unwrap());
        assert_eq!(sender.read_timeout().unwrap(), Some(HEARTBEAT_TIMEOUT));
    }

    #[test]
    fn a_rejected_copy_leaves_the_push_connection_open() {
        let port = port();
        let receiver = NetworkManager::new();
        let (received, contents) = channel();
        let reject_first = AtomicBool::new(true);
        receiver
            .start_receiver(port, move |data, _, _| {
                if reject_first.swap(false, Ordering::Relaxed) {
                    return Err("clipboard temporarily unavailable".to_string());
                }
                received.send(data).unwrap();
                Ok(())
            })
            .unwrap();
        let sender = peer(port);
        wait_for(|| sender.snapshot().phase == PushPhase::Connected);
        let stamp = sender.link.lock().unwrap().baseline.wrapping_add(1);
        let generation = sender.connected_generation(stamp).unwrap();
        let (report, reports) = channel();
        sender.enqueue(
            generation,
            Arc::new(PushBatch::new(
                vec![SendFrame {
                    kind: TYPE_TEXT,
                    data: b"reject".to_vec(),
                }],
                move |_, delivery| {
                    report.send(delivery.clone()).unwrap();
                },
            )),
        );
        let delivery = reports.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(delivery.state, DeliveryState::Failed);
        assert!(!delivery.reconnect);
        assert_eq!(sender.connected_generation(stamp), Some(generation));
        sender.enqueue(generation, batch(b"reject"));
        assert_eq!(
            contents.recv_timeout(Duration::from_secs(2)).unwrap(),
            b"reject"
        );
        sender.stop();
        receiver.disconnect();
    }

    #[test]
    fn repeated_clipboard_stamp_changes_deliver_the_same_payload_only_once() {
        let port = port();
        let receiver = NetworkManager::new();
        let (received, contents) = channel();
        receiver
            .start_receiver(port, move |data, _, _| {
                received.send(data).unwrap();
            })
            .unwrap();
        let sender = peer(port);
        wait_for(|| sender.snapshot().phase == PushPhase::Connected);
        let baseline = sender.link.lock().unwrap().baseline;
        let enqueue = |offset, text| {
            let generation = sender
                .connected_generation(baseline.wrapping_add(offset))
                .unwrap();
            sender.enqueue(generation, batch(text));
        };

        enqueue(1, b"one clipboard copy");
        assert_eq!(
            contents.recv_timeout(Duration::from_secs(2)).unwrap(),
            b"one clipboard copy"
        );
        wait_for(|| sender.snapshot().delivered == 1);
        thread::sleep(Duration::from_millis(1900));
        enqueue(2, b"one clipboard copy");
        assert_eq!(
            contents.recv_timeout(Duration::from_millis(400)),
            Err(RecvTimeoutError::Timeout)
        );

        enqueue(3, b"another copy");
        assert_eq!(
            contents.recv_timeout(Duration::from_secs(2)).unwrap(),
            b"another copy"
        );
        enqueue(4, b"one clipboard copy");
        assert_eq!(
            contents.recv_timeout(Duration::from_secs(2)).unwrap(),
            b"one clipboard copy"
        );
        wait_for(|| sender.snapshot().delivered == 3);
        thread::sleep(REPEATED_COPY_WINDOW);
        enqueue(5, b"one clipboard copy");
        assert_eq!(
            contents.recv_timeout(Duration::from_secs(2)).unwrap(),
            b"one clipboard copy"
        );

        sender.stop();
        receiver.disconnect();
    }

    #[test]
    fn push_recovers_after_receiver_restart_without_a_new_clipboard_copy() {
        let port = port();
        let old_receiver = NetworkManager::new();
        let (received_before, contents_before) = channel();
        old_receiver
            .start_receiver(port, move |data, _, _| {
                received_before.send(data).unwrap();
            })
            .unwrap();
        let sender = peer(port);
        wait_for(|| sender.snapshot().phase == PushPhase::Connected);
        let first_generation = sender.link.lock().unwrap().generation;
        sender.enqueue(first_generation, batch(b"copy before restart"));
        assert_eq!(
            contents_before
                .recv_timeout(Duration::from_secs(2))
                .unwrap(),
            b"copy before restart"
        );
        wait_for(|| sender.snapshot().delivered == 1);

        old_receiver.disconnect();
        wait_for(|| sender.snapshot().phase == PushPhase::Reconnecting);
        let receiver = NetworkManager::new();
        let (received, contents) = channel();
        receiver
            .start_receiver(port, move |data, _, _| {
                received.send(data).unwrap();
            })
            .unwrap();
        wait_for(|| sender.snapshot().phase == PushPhase::Connected);
        let generation = sender.link.lock().unwrap().generation;
        assert_ne!(generation, first_generation);

        assert_eq!(
            contents.recv_timeout(HEARTBEAT_TIMEOUT * 4),
            Err(RecvTimeoutError::Timeout)
        );
        assert!(sender.snapshot().phase == PushPhase::Connected);
        assert_eq!(sender.link.lock().unwrap().generation, generation);
        assert_eq!(receiver.connection_snapshot().peer_count, 1);
        assert_eq!(sender.snapshot().delivered, 1);

        sender.enqueue(generation, batch(b"first new copy"));
        assert_eq!(
            contents.recv_timeout(Duration::from_secs(2)).unwrap(),
            b"first new copy"
        );

        sender.stop();
        receiver.disconnect();
    }

    #[test]
    fn reports_an_incompatible_listener_and_connects_once_it_is_replaced() {
        let port = port();
        let legacy = NetworkManager::new();
        legacy.start_server(port, |_, _| {}).unwrap();
        let sender = peer(port);
        wait_for(|| sender.snapshot().phase == PushPhase::Connected);
        assert!(legacy.send_text("reply from a two-way listener").is_err());
        wait_for(|| {
            let snapshot = sender.snapshot();
            snapshot.phase == PushPhase::Reconnecting
                && snapshot.detail.as_deref().is_some_and(|detail| {
                    detail.contains("类型 0x01") && detail.contains("多设备接收")
                })
        });

        legacy.disconnect();
        let receiver = NetworkManager::new();
        receiver.start_receiver(port, |_, _, _| {}).unwrap();
        wait_for(|| sender.snapshot().phase == PushPhase::Connected);
        assert!(sender.snapshot().detail.is_none());
        sender.stop();
        receiver.disconnect();
    }

    #[test]
    fn push_links_remain_independent_and_reconnect_without_replaying() {
        let first_port = port();
        let first_receiver = NetworkManager::new();
        let (first_sent, first_got) = channel();
        first_receiver
            .start_receiver(first_port, move |data, _, _| {
                first_sent.send(data).unwrap();
            })
            .unwrap();
        let second_port = port();
        let second_receiver = NetworkManager::new();
        let (second_sent, second_got) = channel();
        let first = peer(first_port);
        let second = peer(second_port);

        wait_for(|| {
            first.snapshot().phase == PushPhase::Connected
                && second.snapshot().phase == PushPhase::Reconnecting
        });
        assert!(second.snapshot().detail.is_some());
        let stamp = first.link.lock().unwrap().baseline;
        assert_eq!(
            first.connected_generation(stamp),
            None,
            "existing clipboard was eligible"
        );
        let first_generation = first.connected_generation(stamp.wrapping_add(1)).unwrap();
        let before = batch(b"first clipboard change");
        first.enqueue(first_generation, Arc::clone(&before));
        assert_eq!(
            first_got.recv_timeout(Duration::from_secs(2)).unwrap(),
            b"first clipboard change"
        );

        second_receiver
            .start_receiver(second_port, move |data, _, _| {
                second_sent.send(data).unwrap();
            })
            .unwrap();
        wait_for(|| second.snapshot().phase == PushPhase::Connected);
        assert!(second.snapshot().detail.is_none());
        assert_eq!(
            second_got.recv_timeout(Duration::from_millis(180)),
            Err(RecvTimeoutError::Timeout)
        );
        let second_stamp = second.link.lock().unwrap().baseline.wrapping_add(1);
        let old_generation = second.connected_generation(second_stamp).unwrap();

        second
            .link
            .lock()
            .unwrap()
            .socket
            .as_ref()
            .unwrap()
            .shutdown(Shutdown::Both)
            .unwrap();
        wait_for(|| second.snapshot().phase == PushPhase::Reconnecting);
        assert_eq!(first.snapshot().delivered, 1);
        wait_for(|| second.snapshot().phase == PushPhase::Connected);
        let current_stamp = second.link.lock().unwrap().baseline.wrapping_add(1);
        let new_generation = second.connected_generation(current_stamp).unwrap();
        assert_ne!(old_generation, new_generation);
        second.enqueue(old_generation, batch(b"stale clipboard"));
        assert_eq!(
            second_got.recv_timeout(Duration::from_millis(180)),
            Err(RecvTimeoutError::Timeout)
        );

        let later = batch(b"copied after reconnect");
        first.enqueue(first_generation, Arc::clone(&later));
        second.enqueue(new_generation, later);
        assert_eq!(
            first_got.recv_timeout(Duration::from_secs(2)).unwrap(),
            b"copied after reconnect"
        );
        assert_eq!(
            second_got.recv_timeout(Duration::from_secs(2)).unwrap(),
            b"copied after reconnect"
        );

        second.stop();
        wait_for(|| second_receiver.connection_snapshot().peer_count == 0);
        second.enqueue(new_generation, batch(b"copied after pause"));
        assert_eq!(
            second_got.recv_timeout(Duration::from_millis(150)),
            Err(RecvTimeoutError::Timeout)
        );
        first.stop();
        wait_for(|| first_receiver.connection_snapshot().peer_count == 0);
        first_receiver.disconnect();
        second_receiver.disconnect();
    }
}
