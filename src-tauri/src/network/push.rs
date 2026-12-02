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
    pub frames: Vec<SendFrame>,
    pub on_delivery: Box<dyn Fn(&[SendFrame], &Delivery) + Send + Sync>,
}

struct Link {
    snapshot: PushPeerSnapshot,
    generation: u64,
    baseline: ClipboardStamp,
    socket: Option<TcpStream>,
    pending: Option<Arc<PushBatch>>,
    stopped: bool,
}

pub(crate) struct PushPeer {
    link: Mutex<Link>,
    retry: Condvar,
    changed: Arc<dyn Fn() + Send + Sync>,
}

impl PushPeer {
    pub fn start(target: SendTarget, changed: Arc<dyn Fn() + Send + Sync>) -> Arc<Self> {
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
                stopped: false,
            }),
            retry: Condvar::new(),
            changed,
        });
        let worker = Arc::clone(&peer);
        thread::spawn(move || worker.run(&target));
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
        {
            link.pending = Some(batch);
        }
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

    fn run(&self, target: &SendTarget) {
        while !self.link.lock().unwrap().stopped {
            self.open(target).ok();
            let mut link = self.link.lock().unwrap();
            link.socket = None;
            link.pending = None;
            if link.stopped {
                return;
            }
            let changed = link.snapshot.phase != PushPhase::Reconnecting;
            link.snapshot.phase = PushPhase::Reconnecting;
            drop(link);
            if changed {
                (self.changed)();
            }
            let link = self.link.lock().unwrap();
            drop(
                self.retry
                    .wait_timeout_while(link, Duration::from_secs(1), |link| !link.stopped)
                    .unwrap(),
            );
        }
    }

    fn open(&self, target: &SendTarget) -> IoResult<()> {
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
                link.pending.take()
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
                    link.snapshot.detail = delivery.detail.clone();
                    if sent {
                        link.snapshot.delivered += 1;
                    } else {
                        link.snapshot.phase = PushPhase::Reconnecting;
                    }
                }
                (batch.on_delivery)(&batch.frames, &delivery);
                (self.changed)();
                if !sent {
                    return Ok(());
                }
                last_seen = Instant::now();
            }
            if last_heartbeat.elapsed() >= HEARTBEAT_INTERVAL {
                NetworkManager::write_control_frame(stream, TYPE_HEARTBEAT, 0)?;
                last_heartbeat = Instant::now();
            }
            if last_seen.elapsed() >= HEARTBEAT_TIMEOUT {
                return Err(ErrorKind::TimedOut.into());
            }

            // Peek distinguishes an idle socket from a truncated control frame.
            stream.set_read_timeout(Some(Duration::from_millis(100)))?;
            match stream.peek(&mut [0]) {
                Ok(0) => return Ok(()),
                Ok(_) => {
                    stream.set_read_timeout(Some(HEARTBEAT_TIMEOUT))?;
                    let header = MessageHeader::from_reader(stream)?;
                    if header.data_len != 0
                        || !matches!(header.msg_type, TYPE_HEARTBEAT | TYPE_ACK | TYPE_NACK)
                    {
                        return Err(ErrorKind::InvalidData.into());
                    }
                    last_seen = Instant::now();
                }
                Err(error)
                    if matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {}
                Err(error) => return Err(error),
            }
        }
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
        Arc::new(PushBatch {
            frames: vec![SendFrame {
                kind: TYPE_TEXT,
                data: text.to_vec(),
            }],
            on_delivery: Box::new(|_, _| {}),
        })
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
