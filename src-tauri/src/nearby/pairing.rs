use std::{
    io,
    net::{Ipv4Addr, UdpSocket},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

use ring::{
    hmac,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};
use tauri::{command, AppHandle, Manager, State};

use crate::{
    commands::{manual, AppState},
    config::{AppConfig, PairedReceiver, PairingKey, SavedTarget, SendTarget},
};

use super::{clipboard_port, scan, NearbyDevice, DISCOVERY_PORT};

const REQUEST: &[u8] = b"ClipShare/pair/1?";
const RESPONSE: &[u8] = b"ClipShare/pair/1!";
const ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const CODE_SECONDS: u64 = 120;
const MAX_KEYS: usize = 32;
const PROBE_TIMEOUT: Duration = Duration::from_millis(700);

pub(super) fn is_request(packet: &[u8]) -> bool {
    packet.starts_with(REQUEST)
}

struct Offer {
    code: [u8; 12],
    expires: Instant,
    attempts: u8,
}

struct LocalIdentity {
    device_id: Option<[u8; 16]>,
    keys: Vec<PairingKey>,
    offer: Option<Offer>,
}

pub(crate) struct PairingState(Mutex<LocalIdentity>);

impl Default for PairingState {
    fn default() -> Self {
        let config = AppConfig::load();
        Self(Mutex::new(LocalIdentity {
            device_id: config.discovery_id,
            keys: config.pairing_keys,
            offer: None,
        }))
    }
}

#[derive(Serialize)]
pub(crate) struct PairingOffer {
    code: String,
    expires_in: u64,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "request", rename_all = "snake_case")]
enum Request {
    Pair {
        id: [u8; 16],
        proof: [u8; 32],
        ip: Ipv4Addr,
        port: u16,
    },
    Verify {
        id: [u8; 16],
        nonce: [u8; 16],
        ip: Ipv4Addr,
        port: u16,
    },
}

#[derive(Deserialize, Serialize)]
struct Reply {
    device_id: [u8; 16],
    port: u16,
    proof: [u8; 32],
}

fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut value = [0; N];
    SystemRandom::new()
        .fill(&mut value)
        .map_err(|_| io::Error::other("系统随机数不可用"))?;
    Ok(value)
}

fn mac(secret: &[u8], message: &[u8]) -> [u8; 32] {
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, secret), message)
        .as_ref()
        .try_into()
        .unwrap()
}

fn pairing_key(code: &[u8], id: [u8; 16]) -> PairingKey {
    PairingKey {
        id,
        secret: mac(code, &id),
    }
}

fn reply_message(device_id: [u8; 16], nonce: [u8; 16], ip: Ipv4Addr, port: u16) -> [u8; 38] {
    let mut message = [0; 38];
    message[..16].copy_from_slice(&device_id);
    message[16..32].copy_from_slice(&nonce);
    message[32..36].copy_from_slice(&ip.octets());
    message[36..].copy_from_slice(&port.to_be_bytes());
    message
}

impl Reply {
    fn new(device_id: [u8; 16], ip: Ipv4Addr, port: u16, nonce: [u8; 16], secret: &[u8]) -> Self {
        Self {
            device_id,
            port,
            proof: mac(secret, &reply_message(device_id, nonce, ip, port)),
        }
    }

    fn verify(&self, key: &PairingKey, nonce: [u8; 16], ip: Ipv4Addr, port: u16) -> io::Result<()> {
        if self.port != port
            || hmac::verify(
                &hmac::Key::new(hmac::HMAC_SHA256, &key.secret),
                &reply_message(self.device_id, nonce, ip, port),
                &self.proof,
            )
            .is_err()
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "设备身份验证失败",
            ));
        }
        Ok(())
    }
}

impl PairingState {
    pub(super) fn device_id(&self) -> Option<[u8; 16]> {
        self.0.lock().unwrap().device_id
    }

    pub(super) fn respond(&self, packet: &[u8], port: u16) -> Option<Vec<u8>> {
        let request = serde_json::from_slice(packet.strip_prefix(REQUEST)?).ok()?;
        let (ip, requested_port) = match request {
            Request::Pair { ip, port, .. } | Request::Verify { ip, port, .. } => (ip, port),
        };
        if requested_port != port
            || !if_addrs::get_if_addrs()
                .ok()?
                .iter()
                .any(|address| address.ip() == ip)
        {
            return None;
        }
        let mut identity = self.0.lock().unwrap();
        let device_id = identity.device_id?;
        let reply = match request {
            Request::Pair { id, proof, .. } => {
                let offer = identity.offer.as_mut()?;
                if offer.attempts == 0 || Instant::now() >= offer.expires {
                    identity.offer = None;
                    return None;
                }
                offer.attempts -= 1;
                let key = pairing_key(&offer.code, id);
                hmac::verify(
                    &hmac::Key::new(hmac::HMAC_SHA256, &key.secret),
                    b"pair request",
                    &proof,
                )
                .ok()?;
                AppConfig::update(|config| {
                    if config.pairing_keys.len() >= MAX_KEYS {
                        return Err("接收端的配对名额已用完。".into());
                    }
                    config.pairing_keys.push(key.clone());
                    Ok(())
                })
                .ok()?;
                let reply = Reply::new(device_id, ip, port, id, &key.secret);
                identity.keys.push(key);
                identity.offer = None;
                reply
            }
            Request::Verify { id, nonce, .. } => {
                let key = identity.keys.iter().find(|key| key.id == id)?;
                Reply::new(device_id, ip, port, nonce, &key.secret)
            }
        };
        let mut message = RESPONSE.to_vec();
        message.extend(serde_json::to_vec(&reply).ok()?);
        Some(message)
    }
}

#[command]
pub(crate) async fn create_pairing_code(app: AppHandle) -> Result<PairingOffer, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if clipboard_port(&app).is_none() {
            return Err("请先开启多设备接收。".into());
        }
        let state = app.state::<PairingState>();
        let mut identity = state.0.lock().unwrap();
        if identity.keys.len() >= MAX_KEYS {
            return Err("接收端的配对名额已用完。".into());
        }
        if identity.device_id.is_none() {
            let id = random().map_err(|error| error.to_string())?;
            AppConfig::update(|config| {
                config.discovery_id = Some(id);
                Ok(())
            })?;
            identity.device_id = Some(id);
        }
        let code = random::<12>()
            .map_err(|error| error.to_string())?
            .map(|value| ALPHABET[usize::from(value & 31)]);
        identity.offer = Some(Offer {
            code,
            expires: Instant::now() + Duration::from_secs(CODE_SECONDS),
            attempts: 6,
        });
        let code = code
            .chunks(4)
            .map(|part| std::str::from_utf8(part).unwrap())
            .collect::<Vec<_>>()
            .join("-");
        Ok(PairingOffer {
            code,
            expires_in: CODE_SECONDS,
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

fn exchange(ip: Ipv4Addr, request: &Request) -> io::Result<Reply> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.connect((ip, DISCOVERY_PORT))?;
    socket.set_read_timeout(Some(PROBE_TIMEOUT))?;
    let mut message = REQUEST.to_vec();
    message.extend(serde_json::to_vec(request)?);
    socket.send(&message)?;
    let mut buffer = [0; 1024];
    let size = socket.recv(&mut buffer)?;
    let body = buffer[..size]
        .strip_prefix(RESPONSE)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "无效的设备回复"))?;
    Ok(serde_json::from_slice(body)?)
}

#[command]
pub(crate) async fn pair_nearby_receiver(
    target: SendTarget,
    name: String,
    code: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<SavedTarget>, String> {
    let target = target.normalized()?;
    let code = code.replace(['-', ' '], "").to_ascii_uppercase();
    if code.len() != 12 || !code.bytes().all(|letter| ALPHABET.contains(&letter)) {
        return Err("请输入接收端显示的 12 位配对码。".into());
    }
    let _operation = manual::lock_operation(&state)?;
    tauri::async_runtime::spawn_blocking(move || {
        let ip = target
            .ip
            .parse::<Ipv4Addr>()
            .map_err(|_| "请选择附近列表中的 IPv4 设备。")?;
        let id = random().map_err(|error| error.to_string())?;
        let key = pairing_key(code.as_bytes(), id);
        let proof = mac(&key.secret, b"pair request");
        let reply = exchange(
            ip,
            &Request::Pair {
                id,
                proof,
                ip,
                port: target.port,
            },
        )
        .map_err(|_| "配对未响应，请确认配对码、有效期和接收状态。")?;
        reply
            .verify(&key, id, ip, target.port)
            .map_err(|error| error.to_string())?;
        let pair = PairedReceiver {
            target,
            device_id: reply.device_id,
            key,
        };
        manual::remember_pair(&app, pair, &name)
    })
    .await
    .map_err(|error| error.to_string())?
}

pub(crate) fn verify_saved_endpoint(target: &SendTarget) -> io::Result<()> {
    let config = AppConfig::load();
    let Some(paired) = config
        .paired_receivers
        .iter()
        .find(|paired| paired.target == *target)
    else {
        return Ok(());
    };
    verify_address(&target.ip, target.port, paired)
}

pub(crate) fn verify_address(ip: &str, port: u16, paired: &PairedReceiver) -> io::Result<()> {
    let ip = ip.parse::<Ipv4Addr>().map_err(io::Error::other)?;
    let nonce = random()?;
    let request = Request::Verify {
        id: paired.key.id,
        nonce,
        ip,
        port,
    };
    let reply = exchange(ip, &request).map_err(|_| {
        io::Error::new(
            io::ErrorKind::TimedOut,
            "未找到已配对设备，正在等待同网段发现",
        )
    })?;
    reply.verify(&paired.key, nonce, ip, port)?;
    if reply.device_id != paired.device_id {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "设备身份不匹配",
        ));
    }
    Ok(())
}

fn known_address(peer: &PairedReceiver, devices: &[NearbyDevice]) -> bool {
    devices.iter().any(|device| {
        device.device_id == Some(peer.device_id)
            && device.ip == peer.target.ip
            && device.clipboard_port == Some(peer.target.port)
    })
}

fn apply_discovered_address(app: &AppHandle, peer: &PairedReceiver, devices: &[NearbyDevice]) {
    if known_address(peer, devices) {
        return;
    }
    for device in devices
        .iter()
        .filter(|device| device.device_id == Some(peer.device_id))
    {
        let Some(port) = device.clipboard_port else {
            continue;
        };
        if verify_address(&device.ip, port, peer).is_ok() {
            let next = SendTarget {
                ip: device.ip.clone(),
                port,
            };
            let _ = manual::move_paired_receiver(app, peer, next);
            break;
        }
    }
}

pub(super) fn schedule_address_refresh(
    app: AppHandle,
    paired: &[PairedReceiver],
    devices: &[NearbyDevice],
) {
    let candidates: Vec<_> = devices
        .iter()
        .filter(|device| {
            device.device_id.is_some()
                && paired
                    .iter()
                    .any(|peer| device.device_id == Some(peer.device_id))
        })
        .cloned()
        .collect();
    if !candidates.is_empty() {
        let paired = paired.to_vec();
        thread::spawn(move || {
            for peer in paired {
                apply_discovered_address(&app, &peer, &candidates);
            }
        });
    }
}

pub(super) fn watch_paired_addresses(app: AppHandle) {
    thread::spawn(move || {
        let mut last_remote: Option<Instant> = None;
        loop {
            thread::sleep(Duration::from_secs(15));
            let config = AppConfig::load();
            if config.paired_receivers.is_empty() {
                continue;
            }
            let devices = scan(None, |_| {}).unwrap_or_default();
            for peer in &config.paired_receivers {
                apply_discovered_address(&app, peer, &devices);
            }
            if last_remote.is_some_and(|last| last.elapsed() < Duration::from_secs(120)) {
                continue;
            }
            last_remote = Some(Instant::now());
            let pending: Vec<_> = AppConfig::load()
                .paired_receivers
                .into_iter()
                .filter(|peer| {
                    !known_address(peer, &devices)
                        && verify_address(&peer.target.ip, peer.target.port, peer).is_err()
                })
                .collect();
            if !pending.is_empty() {
                if let Ok(devices) = scan(Some(&config), |_| {}) {
                    for peer in pending {
                        apply_discovered_address(&app, &peer, &devices);
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_reply_binds_the_key_device_port_and_fresh_challenge() {
        let key = pairing_key(b"ABCD2345EFGH", [1; 16]);
        let ip = Ipv4Addr::new(192, 168, 20, 15);
        let reply = Reply::new([2; 16], ip, 9527, [3; 16], &key.secret);
        assert!(reply.verify(&key, [3; 16], ip, 9527).is_ok());
        assert!(reply.verify(&key, [4; 16], ip, 9527).is_err());
        assert!(reply
            .verify(&key, [3; 16], Ipv4Addr::LOCALHOST, 9527)
            .is_err());
        assert!(reply.verify(&key, [3; 16], ip, 9526).is_err());
        let forged = Reply {
            device_id: [9; 16],
            ..reply
        };
        assert!(forged.verify(&key, [3; 16], ip, 9527).is_err());
    }
}
