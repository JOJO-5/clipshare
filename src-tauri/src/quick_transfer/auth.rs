use std::io::{self, Read, Write};

use ring::{
    hmac,
    rand::{SecureRandom, SystemRandom},
};

use crate::config::{AppConfig, PairedReceiver, PairingKey};

pub(super) const MAGIC: &[u8; 4] = b"CSQ4";
const HELLO: &[u8; 4] = b"CS4!";
pub(super) const TAG_SIZE: usize = 32;

pub(super) struct Auth {
    pub(super) key_id: [u8; 16],
    key: hmac::Key,
}

impl Auth {
    fn new(pair: &PairingKey, device: &[u8; 16], client: &[u8; 16], server: &[u8; 16]) -> Self {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &pair.secret);
        let mut context = hmac::Context::with_key(&key);
        context.update(b"ClipShare quick transfer 4");
        context.update(&pair.id);
        context.update(device);
        context.update(client);
        context.update(server);
        Self {
            key_id: pair.id,
            key: hmac::Key::new(hmac::HMAC_SHA256, context.sign().as_ref()),
        }
    }

    fn sign(&self, kind: u8, bytes: &[u8]) -> [u8; TAG_SIZE] {
        let mut context = hmac::Context::with_key(&self.key);
        context.update(&[kind]);
        context.update(bytes);
        context
            .sign()
            .as_ref()
            .try_into()
            .expect("SHA-256 HMAC size")
    }

    fn verify(&self, kind: u8, bytes: &[u8], tag: &[u8; TAG_SIZE]) -> io::Result<()> {
        let mut message = Vec::with_capacity(1 + bytes.len());
        message.push(kind);
        message.extend_from_slice(bytes);
        hmac::verify(&self.key, &message, tag).map_err(|_| denied())
    }

    pub(super) fn offer_tag(&self, offer: &[u8]) -> [u8; TAG_SIZE] {
        self.sign(2, offer)
    }

    pub(super) fn verify_offer(&self, offer: &[u8], tag: &[u8; TAG_SIZE]) -> io::Result<()> {
        self.verify(2, offer, tag)
    }

    pub(super) fn file_tag(&self, index: usize, hash: [u8; 32]) -> [u8; TAG_SIZE] {
        self.sign(3, &file_message(index, hash))
    }

    pub(super) fn verify_file(
        &self,
        index: usize,
        hash: [u8; 32],
        tag: &[u8; TAG_SIZE],
    ) -> io::Result<()> {
        self.verify(3, &file_message(index, hash), tag)
    }
}

fn file_message(index: usize, hash: [u8; 32]) -> [u8; 40] {
    let mut message = [0; 40];
    message[..8].copy_from_slice(&(index as u64).to_be_bytes());
    message[8..].copy_from_slice(&hash);
    message
}

fn nonce() -> io::Result<[u8; 16]> {
    let mut nonce = [0; 16];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| io::Error::other("无法生成设备验证随机数。"))?;
    Ok(nonce)
}

fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "快传设备身份或内容验证失败。",
    )
}

pub(super) fn connect(stream: &mut (impl Read + Write), peer: &PairedReceiver) -> io::Result<Auth> {
    let client = nonce()?;
    stream.write_all(MAGIC)?;
    stream.write_all(&peer.key.id)?;
    stream.write_all(&client)?;
    let mut version = [0; 4];
    stream.read_exact(&mut version)?;
    if &version != HELLO {
        return Err(denied());
    }
    let mut server = [0; 16];
    let mut proof = [0; TAG_SIZE];
    stream.read_exact(&mut server)?;
    stream.read_exact(&mut proof)?;
    let auth = Auth::new(&peer.key, &peer.device_id, &client, &server);
    auth.verify(1, &[], &proof)?;
    Ok(auth)
}

pub(super) fn accept(stream: &mut (impl Read + Write), config: &AppConfig) -> io::Result<Auth> {
    let mut id = [0; 16];
    let mut client = [0; 16];
    stream.read_exact(&mut id)?;
    stream.read_exact(&mut client)?;
    let device = config.discovery_id.as_ref().ok_or_else(denied)?;
    let pair = config
        .pairing_keys
        .iter()
        .find(|key| key.id == id)
        .ok_or_else(denied)?;
    let server = nonce()?;
    let auth = Auth::new(pair, device, &client, &server);
    stream.write_all(HELLO)?;
    stream.write_all(&server)?;
    stream.write_all(&auth.sign(1, &[]))?;
    Ok(auth)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verified_quick_transfer_tags_bind_session_offer_and_file() {
        let pair = PairingKey {
            id: [1; 16],
            secret: [2; 32],
        };
        let sender = Auth::new(&pair, &[3; 16], &[4; 16], &[5; 16]);
        let receiver = Auth::new(&pair, &[3; 16], &[4; 16], &[5; 16]);
        let later = Auth::new(&pair, &[3; 16], &[4; 16], &[6; 16]);
        let offer_tag = sender.offer_tag(b"file offer");
        assert!(receiver.verify_offer(b"file offer", &offer_tag).is_ok());
        assert!(later.verify_offer(b"file offer", &offer_tag).is_err());
        assert!(receiver.verify_offer(b"other offer", &offer_tag).is_err());
        let file_tag = sender.file_tag(7, [8; 32]);
        assert!(receiver.verify_file(7, [8; 32], &file_tag).is_ok());
        assert!(receiver.verify_file(8, [8; 32], &file_tag).is_err());
        assert!(receiver.verify_file(7, [9; 32], &file_tag).is_err());
    }
}
