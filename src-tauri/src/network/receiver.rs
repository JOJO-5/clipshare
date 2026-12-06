use std::net::SocketAddr;

use super::*;

const MAX_RECEIVER_PEERS: usize = 8;
const RECEIVE_BUDGET_BYTES: usize = 128 * 1024 * 1024;

#[derive(Default)]
pub(super) struct ReceiveBudget(AtomicUsize);

impl ReceiveBudget {
    pub(super) fn reserve(&self, size: usize, clipboard_limit: usize) -> Option<ReceiveReservation<'_>> {
        self.0
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                current
                    .checked_add(size)
                    .filter(|total| *total <= RECEIVE_BUDGET_BYTES.max(clipboard_limit))
            })
            .ok()?;
        Some(ReceiveReservation { budget: self, size })
    }
}

pub(super) struct ReceiveReservation<'a> {
    budget: &'a ReceiveBudget,
    size: usize,
}

impl Drop for ReceiveReservation<'_> {
    fn drop(&mut self) {
        self.budget.0.fetch_sub(self.size, Ordering::Relaxed);
    }
}

type ReceiverHandler = Arc<dyn Fn(Vec<u8>, u8, IpAddr) -> Result<(), String> + Send + Sync>;

pub(super) struct ReceiverGroup {
    peers: Mutex<HashMap<SocketAddr, TcpStream>>,
    budget: ReceiveBudget,
    clipboard_limit: Arc<AtomicUsize>,
    session: Arc<AtomicU64>,
    session_id: u64,
    status: Arc<Mutex<ConnectionSnapshot>>,
    status_handler: Arc<Mutex<Option<StatusHandler>>>,
    on_receive: ReceiverHandler,
}

impl ReceiverGroup {
    pub(super) fn stop(&self) {
        for (_, stream) in self.peers.lock().unwrap().drain() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    fn current(&self) -> bool {
        self.session.load(Ordering::SeqCst) == self.session_id
    }

    fn report_peers(&self, peer_count: usize, reason: &'static str) {
        let status = if peer_count == 0 {
            ConnectionStatus::Connecting
        } else {
            ConnectionStatus::Connected
        };
        NetworkManager::apply_status_update(
            &self.status,
            &self.status_handler,
            self.session_id,
            StatusUpdate {
                status,
                reason,
                peer: None,
                peer_count,
            },
        );
    }

    fn listen(self: Arc<Self>, listener: TcpListener) {
        while self.current() {
            match listener.accept() {
                Ok((stream, peer)) => self.add_peer(stream, peer),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(100));
                }
                Err(_) => {
                    self.stop();
                    NetworkManager::transition_status(
                        &self.status,
                        &self.status_handler,
                        self.session_id,
                        ConnectionStatus::Disconnected,
                        "server listener failed",
                        None,
                    );
                    return;
                }
            }
        }
    }

    fn add_peer(self: &Arc<Self>, mut stream: TcpStream, peer: SocketAddr) {
        let mut peers = self.peers.lock().unwrap();
        if !self.current() || peers.len() >= MAX_RECEIVER_PEERS || peers.contains_key(&peer) {
            return;
        }
        if NetworkManager::configure_connected_stream(&stream).is_err() {
            return;
        }
        let (Ok(writer), Ok(shutdown)) = (stream.try_clone(), stream.try_clone()) else {
            return;
        };
        if NetworkManager::write_control_frame(&mut stream, TYPE_ACK, 0).is_err() {
            return;
        }
        peers.insert(peer, shutdown);
        self.report_peers(peers.len(), "sender connected");
        let group = Arc::clone(self);
        thread::spawn(move || group.receive_from(peer, stream, writer));
    }

    fn receive_from(self: Arc<Self>, peer: SocketAddr, stream: TcpStream, writer: TcpStream) {
        let sender = Arc::new(Mutex::new(Some(writer)));
        let heartbeat_stop = Arc::new(AtomicBool::new(false));
        let heartbeat_sender = Arc::clone(&sender);
        let heartbeat_finished = Arc::clone(&heartbeat_stop);
        thread::spawn(move || loop {
            thread::sleep(HEARTBEAT_INTERVAL);
            if heartbeat_finished.load(Ordering::SeqCst) {
                return;
            }
            if NetworkManager::write_sender_control_frame(&heartbeat_sender, TYPE_HEARTBEAT, 0)
                .is_err()
            {
                if let Some(stream) = heartbeat_sender.lock().unwrap().take() {
                    let _ = stream.shutdown(Shutdown::Both);
                }
                return;
            }
        });

        let on_receive = Arc::clone(&self.on_receive);
        let callback = Arc::new(move |data, kind| on_receive(data, kind, peer.ip()));
        let end = NetworkManager::receive_loop(
            stream,
            Arc::clone(&self.session),
            self.session_id,
            callback,
            Arc::clone(&sender),
            Arc::new(Mutex::new(HashMap::new())),
            Some(&self.budget),
            &self.clipboard_limit,
        );
        heartbeat_stop.store(true, Ordering::SeqCst);
        if let Some(stream) = sender.lock().unwrap().take() {
            let _ = stream.shutdown(Shutdown::Both);
        }
        let mut peers = self.peers.lock().unwrap();
        if peers.remove(&peer).is_some() {
            self.report_peers(peers.len(), end.reason());
        }
    }
}

impl NetworkManager {
    pub fn start_receiver<F, R>(&self, port: u16, on_receive: F) -> Result<(), String>
    where
        F: Fn(Vec<u8>, u8, IpAddr) -> R + Send + Sync + 'static,
        R: ReceiveOutcome,
    {
        let (listener, session_id) = self.start_listener(ConnectionEndpoint::Receiver { port })?;
        let group = Arc::new(ReceiverGroup {
            peers: Mutex::new(HashMap::new()),
            budget: ReceiveBudget::default(),
            clipboard_limit: Arc::clone(&self.clipboard_limit),
            session: Arc::clone(&self.session),
            session_id,
            status: Arc::clone(&self.status),
            status_handler: Arc::clone(&self.status_handler),
            on_receive: Arc::new(move |data, kind, source| {
                on_receive(data, kind, source).into_receive_result()
            }),
        });
        *self.receiver_group.lock().unwrap() = Some(Arc::clone(&group));
        thread::spawn(move || group.listen(listener));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_receiver_waits_for_a_previous_listener_to_release_the_port() {
        let previous = TcpListener::bind((std::net::Ipv4Addr::UNSPECIFIED, 0)).unwrap();
        let port = previous.local_addr().unwrap().port();
        let releasing = thread::spawn(move || {
            thread::sleep(Duration::from_millis(120));
            drop(previous);
        });
        let receiver = NetworkManager::new();
        receiver.start_receiver(port, |_, _, _| {}).unwrap();
        assert!(receiver.get_status() == ConnectionStatus::Connecting);
        releasing.join().unwrap();
        receiver.disconnect();
    }

    #[test]
    fn receiver_reuses_memory_after_a_payload_is_released() {
        let budget = ReceiveBudget::default();
        let large = budget.reserve(DEFAULT_CLIPBOARD_LIMIT, DEFAULT_CLIPBOARD_LIMIT).unwrap();
        assert!(budget.reserve(DEFAULT_CLIPBOARD_LIMIT, DEFAULT_CLIPBOARD_LIMIT).is_none());
        assert!(budget.reserve(256, DEFAULT_CLIPBOARD_LIMIT).is_some());
        drop(large);
        assert!(budget.reserve(MAX_CLIPBOARD_LIMIT, MAX_CLIPBOARD_LIMIT).is_some());
    }
}
