use std::{
    collections::{HashMap, HashSet},
    io,
    net::{Ipv4Addr, SocketAddrV4, UdpSocket},
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use if_addrs::{IfAddr, Ifv4Addr};
use serde::{Deserialize, Serialize};
use tauri::{command, ipc::Channel, AppHandle, Manager};

use crate::{
    commands::AppState,
    config::AppConfig,
    network::{ConnectionEndpoint, ConnectionStatus},
    quick_transfer::{self, QuickTransferState},
};

const DISCOVERY_PORT: u16 = 9528;
pub(crate) mod pairing;
mod routes;
const QUERY: &[u8] = b"ClipShare/nearby/1?";
const ANSWER: &[u8] = b"ClipShare/nearby/1!";
const SCAN_TIME: Duration = Duration::from_millis(1200);
const MAX_AUTO_RANGES: usize = 3;
const REMOTE_SCOPE_HELP: &str = "请输入私有 IPv4 地址或 /24 至 /32 网段，例如 192.168.9.0/24。";
static NONCE: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RemoteRange {
    start: Ipv4Addr,
    prefix: u8,
}

impl RemoteRange {
    fn parse(value: &str) -> Result<Option<Self>, String> {
        let value = value.trim();
        if value.is_empty() {
            return Ok(None);
        }
        let (address, prefix) = value.split_once('/').unwrap_or((value, "32"));
        let address: Ipv4Addr = address.parse().map_err(|_| REMOTE_SCOPE_HELP)?;
        let prefix: u8 = prefix.parse().map_err(|_| REMOTE_SCOPE_HELP)?;
        Self::new(address, prefix)
            .map(Some)
            .ok_or(REMOTE_SCOPE_HELP.into())
    }

    fn new(address: Ipv4Addr, prefix: u8) -> Option<Self> {
        if !address.is_private() || !(24..=32).contains(&prefix) {
            return None;
        }
        let mask = u32::MAX << (32 - prefix);
        Some(Self {
            start: Ipv4Addr::from(u32::from(address) & mask),
            prefix,
        })
    }

    fn covers(self, range: Self) -> bool {
        self.prefix <= range.prefix && Self::new(range.start, self.prefix) == Some(self)
    }

    fn hosts(self) -> impl Iterator<Item = Ipv4Addr> {
        let size = 1u32 << (32 - self.prefix);
        let (start, end) = if self.prefix <= 30 {
            (1, size - 1)
        } else {
            (0, size)
        };
        (start..end).map(move |offset| Ipv4Addr::from(u32::from(self.start) + offset))
    }
}

impl std::fmt::Display for RemoteRange {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.prefix == 32 {
            write!(formatter, "{}", self.start)
        } else {
            write!(formatter, "{}/{}", self.start, self.prefix)
        }
    }
}

#[derive(Deserialize, Serialize)]
struct Advertisement {
    nonce: u64,
    name: String,
    clipboard_port: Option<u16>,
    quick_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    device_id: Option<[u8; 16]>,
}

#[derive(Clone, Serialize)]
pub(crate) struct NearbyDevice {
    name: String,
    ip: String,
    clipboard_port: Option<u16>,
    quick_port: Option<u16>,
    device_id: Option<[u8; 16]>,
}

pub(crate) fn start(app: AppHandle) {
    pairing::watch_paired_addresses(app.clone());
    thread::spawn(move || {
        if let Err(error) = respond(&app) {
            log::warn!("LAN discovery responder unavailable: {error}");
        }
    });
}

fn clipboard_port(app: &AppHandle) -> Option<u16> {
    let state = app.state::<AppState>();
    let snapshot = state.network.try_lock().ok()?.connection_snapshot();
    match (snapshot.endpoint, snapshot.status) {
        (Some(ConnectionEndpoint::Receiver { port }), status)
            if status != ConnectionStatus::Disconnected =>
        {
            Some(port)
        }
        _ => None,
    }
}

fn respond(app: &AppHandle) -> io::Result<()> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, DISCOVERY_PORT))?;
    let name = ["COMPUTERNAME", "HOSTNAME"]
        .iter()
        .find_map(|key| {
            std::env::var(key)
                .ok()
                .filter(|value| !value.trim().is_empty())
        })
        .unwrap_or_else(|| "ClipShare".into());
    let name = name
        .chars()
        .filter(|character| !character.is_control())
        .take(64)
        .collect::<String>();
    let mut read = [0; 1024];
    loop {
        let (count, source) = match socket.recv_from(&mut read) {
            Ok(message) => message,
            Err(error) if ignorable_udp_error(&error) => continue,
            Err(error) => return Err(error),
        };
        let packet = &read[..count];
        let Some(nonce) = packet
            .strip_prefix(QUERY)
            .and_then(|body| body.try_into().ok())
            .map(u64::from_be_bytes)
        else {
            if pairing::is_request(packet) {
                if let Some(port) = clipboard_port(app) {
                    if let Some(reply) = app.state::<pairing::PairingState>().respond(packet, port)
                    {
                        let _ = socket.send_to(&reply, source);
                    }
                }
            }
            continue;
        };
        let clipboard_port = clipboard_port(app);
        let quick_port = app
            .state::<QuickTransferState>()
            .receiving()
            .then_some(quick_transfer::PORT);
        if clipboard_port.is_none() && quick_port.is_none() {
            continue;
        }
        let response = Advertisement {
            nonce,
            name: name.clone(),
            clipboard_port,
            quick_port,
            device_id: clipboard_port
                .and_then(|_| app.state::<pairing::PairingState>().device_id()),
        };
        if let Ok(body) = serde_json::to_vec(&response) {
            let mut packet = ANSWER.to_vec();
            packet.extend(body);
            let _ = socket.send_to(&packet, source);
        }
    }
}

#[command]
pub(crate) async fn find_nearby_devices(
    remote_scope: Option<String>,
    progress: Channel<NearbyDevice>,
    app: AppHandle,
) -> Result<NearbySearch, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let config = if let Some(value) = remote_scope {
            let scope = RemoteRange::parse(&value)?.map(|range| range.to_string());
            AppConfig::update(|config| {
                config.remote_discovery = scope;
                Ok(())
            })?
        } else {
            AppConfig::load()
        };
        let mut found = Vec::new();
        let (devices, error) = match scan(Some(&config), |device| {
            found.push(device.clone());
            let _ = progress.send(device.clone());
        }) {
            Ok(devices) => (devices, None),
            Err(error) => (found, Some(format!("搜索提前结束。{error}"))),
        };
        if !config.paired_receivers.is_empty() {
            pairing::schedule_address_refresh(app, &config.paired_receivers, &devices);
        }
        Ok(NearbySearch {
            devices,
            remote_scope: config.remote_discovery,
            error,
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

#[derive(Serialize)]
pub(crate) struct NearbySearch {
    devices: Vec<NearbyDevice>,
    remote_scope: Option<String>,
    error: Option<String>,
}

fn saved_range(config: &AppConfig) -> Option<RemoteRange> {
    config
        .remote_discovery
        .as_deref()
        .and_then(|value| RemoteRange::parse(value).ok().flatten())
}

fn known_private_addresses(config: &AppConfig) -> impl Iterator<Item = Ipv4Addr> + '_ {
    config
        .send_targets
        .iter()
        .map(|saved| saved.target.ip.as_str())
        .chain(std::iter::once(config.target_ip.as_str()))
        .filter_map(|ip| ip.parse::<Ipv4Addr>().ok())
        .chain(config.last_quick_target)
        .chain(config.last_quick_source)
        .filter(Ipv4Addr::is_private)
}

fn on_local_network(ip: Ipv4Addr, interfaces: &[Ifv4Addr]) -> bool {
    interfaces.iter().any(|interface| {
        interface
            .broadcast
            .is_some_and(|address| address != interface.ip)
            && u32::from(ip) & u32::from(interface.netmask)
                == u32::from(interface.ip) & u32::from(interface.netmask)
    })
}

fn remote_ranges(
    config: &AppConfig,
    routes: impl IntoIterator<Item = RemoteRange>,
    local_interfaces: &[Ifv4Addr],
) -> Vec<RemoteRange> {
    let mut ranges: Vec<_> = saved_range(config).into_iter().collect();
    let limit = ranges.len() + MAX_AUTO_RANGES;
    let routes: Vec<_> = routes.into_iter().collect();
    let saved_networks = known_private_addresses(config)
        .filter(|ip| !on_local_network(*ip, local_interfaces))
        .filter_map(|ip| {
            let host = RemoteRange {
                start: ip,
                prefix: 32,
            };
            routes
                .iter()
                .copied()
                .filter(|route| route.covers(host))
                .max_by_key(|route| route.prefix)
                .or_else(|| RemoteRange::new(ip, 24))
        });
    for range in saved_networks.chain(routes.iter().copied()) {
        if ranges.len() == limit {
            break;
        }
        if !ranges.iter().any(|existing| existing.covers(range))
            && range
                .hosts()
                .any(|host| !on_local_network(host, local_interfaces))
        {
            ranges.push(range);
        }
    }
    ranges
}

fn scan(
    config: Option<&AppConfig>,
    on_device: impl FnMut(&NearbyDevice),
) -> io::Result<Vec<NearbyDevice>> {
    let mut own = HashSet::from([Ipv4Addr::LOCALHOST]);
    let mut broadcasts = HashSet::from([Ipv4Addr::BROADCAST]);
    let mut local_interfaces = Vec::new();
    for interface in if_addrs::get_if_addrs().unwrap_or_default() {
        if let IfAddr::V4(address) = interface.addr {
            own.insert(address.ip);
            if let Some(broadcast) = address.broadcast {
                broadcasts.insert(broadcast);
            }
            local_interfaces.push(address);
        }
    }
    let mut direct = HashSet::new();
    if let Some(config) = config {
        direct.extend(known_private_addresses(config));
        let explicit = saved_range(config);
        for range in remote_ranges(config, routes::remote_ipv4_ranges(), &local_interfaces) {
            direct.extend(
                range.hosts().filter(|ip| {
                    Some(range) == explicit || !on_local_network(*ip, &local_interfaces)
                }),
            );
        }
    }
    direct.retain(|ip| !own.contains(ip) && !broadcasts.contains(ip));
    probe(DISCOVERY_PORT, &own, broadcasts, direct, on_device)
}

fn probe(
    port: u16,
    own: &HashSet<Ipv4Addr>,
    broadcasts: impl IntoIterator<Item = Ipv4Addr>,
    direct: impl IntoIterator<Item = Ipv4Addr>,
    mut on_device: impl FnMut(&NearbyDevice),
) -> io::Result<Vec<NearbyDevice>> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.set_broadcast(true)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let nonce = (now.as_nanos() as u64) ^ NONCE.fetch_add(1, Ordering::Relaxed);
    let mut query = QUERY.to_vec();
    query.extend(nonce.to_be_bytes());
    let mut last_error = None;
    let mut sent = false;
    for (index, address) in broadcasts.into_iter().chain(direct).enumerate() {
        if index > 0 && index % 32 == 0 {
            thread::sleep(Duration::from_millis(10));
        }
        let destination = SocketAddrV4::new(address, port);
        let result = match socket.send_to(&query, destination) {
            Err(error) if ignorable_udp_error(&error) => socket.send_to(&query, destination),
            result => result,
        };
        match result {
            Ok(_) => sent = true,
            Err(error) => last_error = Some(error),
        }
    }
    if !sent {
        return Err(last_error.unwrap_or_else(|| io::Error::other("no LAN interface")));
    }

    let deadline = Instant::now() + SCAN_TIME;
    let mut results = HashMap::new();
    let mut read = [0; 1024];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        socket.set_read_timeout(Some(remaining))?;
        match socket.recv_from(&mut read) {
            Ok((count, std::net::SocketAddr::V4(source))) if !own.contains(source.ip()) => {
                if let Some(device) = parse_response(&read[..count], nonce, *source.ip()) {
                    results.entry(*source.ip()).or_insert_with(|| {
                        on_device(&device);
                        device
                    });
                }
            }
            Ok(_) => {}
            Err(error) if ignorable_udp_error(&error) => continue,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                break
            }
            Err(error) => return Err(error),
        }
    }
    let mut devices: Vec<_> = results.into_values().collect();
    devices.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.ip.cmp(&right.ip))
    });
    Ok(devices)
}

fn ignorable_udp_error(error: &io::Error) -> bool {
    // Windows can report an ICMP port-unreachable as a reset on an unconnected UDP socket.
    if matches!(
        error.kind(),
        io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionRefused
            | io::ErrorKind::Interrupted
    ) {
        return true;
    }
    // An oversized datagram is discarded by Winsock.
    cfg!(windows) && error.raw_os_error() == Some(10040)
}

fn parse_response(packet: &[u8], nonce: u64, ip: Ipv4Addr) -> Option<NearbyDevice> {
    let body = packet.strip_prefix(ANSWER)?;
    let reply: Advertisement = serde_json::from_slice(body).ok()?;
    if reply.nonce != nonce
        || (reply.clipboard_port.is_none() && reply.quick_port.is_none())
        || reply.clipboard_port == Some(0)
        || reply.quick_port == Some(0)
    {
        return None;
    }
    let name = reply
        .name
        .chars()
        .filter(|character| !character.is_control())
        .take(64)
        .collect();
    Some(NearbyDevice {
        name,
        ip: ip.to_string(),
        clipboard_port: reply.clipboard_port,
        quick_port: reply.quick_port,
        device_id: reply.device_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_uses_saved_ip_and_explicit_route_without_a_configured_scope() {
        let config = AppConfig {
            target_ip: "192.168.9.163".into(),
            ..AppConfig::default()
        };
        let routed = RemoteRange::parse("172.20.70.64/26").unwrap().unwrap();
        let scopes: Vec<_> = remote_ranges(&config, [routed], &[])
            .into_iter()
            .map(|range| range.to_string())
            .collect();
        assert_eq!(scopes, ["192.168.9.0/24", "172.20.70.64/26"]);
    }

    #[test]
    fn discovery_uses_the_specific_route_and_skips_locally_broadcast_networks() {
        let config = AppConfig {
            target_ip: "192.168.9.163".into(),
            last_quick_target: Some(Ipv4Addr::new(192, 168, 60, 51)),
            ..AppConfig::default()
        };
        let interface = Ifv4Addr {
            ip: Ipv4Addr::new(192, 168, 60, 15),
            netmask: Ipv4Addr::new(255, 255, 255, 0),
            prefixlen: 24,
            broadcast: Some(Ipv4Addr::new(192, 168, 60, 255)),
        };
        let route = RemoteRange::new(Ipv4Addr::new(192, 168, 9, 128), 25).unwrap();
        let local = RemoteRange::new(interface.ip, 24).unwrap();
        let scopes = remote_ranges(&config, [route, local], &[interface]);
        assert_eq!(scopes, [route]);
        assert!(RemoteRange::new(Ipv4Addr::UNSPECIFIED, 0).is_none());
        assert!(RemoteRange::new(Ipv4Addr::new(192, 168, 0, 0), 16).is_none());
    }

    #[test]
    fn discovery_uses_the_last_incoming_quick_transfer_without_an_explicit_route() {
        let source = Ipv4Addr::new(192, 168, 60, 51);
        let target = Ipv4Addr::new(192, 168, 9, 163);
        let config = AppConfig {
            last_quick_source: Some(source),
            last_quick_target: Some(target),
            ..AppConfig::default()
        };
        let saved: AppConfig = serde_json::from_value(serde_json::to_value(config).unwrap()).unwrap();
        let interface = Ifv4Addr {
            ip: Ipv4Addr::new(192, 168, 9, 42),
            netmask: Ipv4Addr::new(255, 255, 255, 0),
            prefixlen: 24,
            broadcast: Some(Ipv4Addr::new(192, 168, 9, 255)),
        };

        let addresses: HashSet<_> = known_private_addresses(&saved).collect();
        assert_eq!(addresses, HashSet::from([source, target]));
        assert_eq!(remote_ranges(&saved, [], &[interface]), [RemoteRange::new(source, 24).unwrap()]);
    }

    #[test]
    fn additional_scope_is_kept_alongside_the_bounded_automatic_ranges() {
        let config = AppConfig {
            remote_discovery: Some("192.168.9.0/24".into()),
            ..AppConfig::default()
        };
        let routes = (60..70)
            .map(|subnet| RemoteRange::new(Ipv4Addr::new(192, 168, subnet, 0), 24).unwrap());
        let ranges = remote_ranges(&config, routes, &[]);
        assert_eq!(
            ranges.first().map(ToString::to_string).as_deref(),
            Some("192.168.9.0/24")
        );
        assert_eq!(ranges.len(), 1 + MAX_AUTO_RANGES);
    }

    #[test]
    fn remote_discovery_queries_only_the_requested_private_addresses() {
        let range = RemoteRange::parse(" 192.168.9.135/24 ").unwrap().unwrap();
        let hosts = range.hosts().collect::<Vec<_>>();
        assert_eq!(range.to_string(), "192.168.9.0/24");
        assert_eq!(hosts.len(), 254);
        assert_eq!(hosts[0], Ipv4Addr::new(192, 168, 9, 1));
        assert_eq!(hosts[253], Ipv4Addr::new(192, 168, 9, 254));

        let host = RemoteRange::parse("192.168.60.10").unwrap().unwrap();
        assert_eq!(
            host.hosts().collect::<Vec<_>>(),
            [Ipv4Addr::new(192, 168, 60, 10)]
        );
        assert!(RemoteRange::parse("").unwrap().is_none());
        assert!(RemoteRange::parse("192.168.0.0/16").is_err());
        assert!(RemoteRange::parse("8.8.8.0/24").is_err());
        assert!(RemoteRange::parse("192.168.9.0/33").is_err());
    }

    #[test]
    fn discovery_receives_the_clipshare_reply_to_an_explicit_unicast() {
        let address = Ipv4Addr::new(127, 0, 0, 2);
        let receiver = UdpSocket::bind((address, 0)).unwrap();
        receiver
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let port = receiver.local_addr().unwrap().port();
        let responder = thread::spawn(move || {
            let mut packet = [0; 128];
            let (size, sender) = receiver.recv_from(&mut packet).unwrap();
            let nonce = u64::from_be_bytes(
                packet[..size]
                    .strip_prefix(QUERY)
                    .unwrap()
                    .try_into()
                    .unwrap(),
            );
            let mut reply = ANSWER.to_vec();
            reply.extend(
                serde_json::to_vec(&Advertisement {
                    nonce,
                    name: "Remote ClipShare".into(),
                    clipboard_port: Some(9527),
                    quick_port: Some(9528),
                    device_id: None,
                })
                .unwrap(),
            );
            receiver.send_to(&reply, sender).unwrap();
        });
        // The port is closed on .1 and open on .2. A negative UDP reply
        // from one candidate must not prevent discovery of the other.
        let (report, reports) = std::sync::mpsc::channel();
        let scan = thread::spawn(move || {
            probe(
                port,
                &HashSet::new(),
                [],
                [Ipv4Addr::LOCALHOST, address],
                |device| {
                    report.send(device.clone()).unwrap();
                },
            )
            .unwrap()
        });
        let first = reports.recv_timeout(SCAN_TIME).unwrap();
        assert_eq!(first.ip, address.to_string());
        assert!(
            !scan.is_finished(),
            "the scanner should report devices before it finishes"
        );
        let devices = scan.join().unwrap();
        responder.join().unwrap();
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].ip, address.to_string());
        assert_eq!(devices[0].clipboard_port, Some(9527));
        assert_eq!(devices[0].quick_port, Some(9528));
    }

    #[test]
    fn discovery_ignores_stale_responses_and_uses_the_replying_address() {
        let mut answer = ANSWER.to_vec();
        answer.extend(
            serde_json::to_vec(&Advertisement {
                nonce: 11,
                name: "office".into(),
                clipboard_port: Some(9527),
                quick_port: Some(9528),
                device_id: None,
            })
            .unwrap(),
        );
        let address = Ipv4Addr::new(192, 168, 20, 15);
        assert!(parse_response(&answer, 10, address).is_none());
        let result = parse_response(&answer, 11, address).unwrap();
        assert_eq!(result.ip, "192.168.20.15");
        assert_eq!(result.quick_port, Some(9528));
        assert_eq!(result.clipboard_port, Some(9527));
    }
}
