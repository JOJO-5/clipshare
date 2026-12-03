use std::time::Instant;

use crate::config::SendTarget;

use super::*;

pub(crate) struct SendFrame {
    pub kind: u8,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum DeliveryState {
    Sent,
    Offline,
    Failed,
}

#[derive(Clone, Serialize)]
pub(crate) struct Delivery {
    pub target: SendTarget,
    pub state: DeliveryState,
    pub acknowledged: usize,
    pub total: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip)]
    pub(super) reconnect: bool,
}

pub(crate) fn send_frames(target: SendTarget, frames: &[SendFrame], start: usize) -> Delivery {
    let mut result = Delivery {
        target,
        state: DeliveryState::Failed,
        acknowledged: start,
        total: frames.len(),
        detail: None,
        reconnect: false,
    };
    if let Err(error) = crate::nearby::pairing::verify_saved_endpoint(&result.target) {
        result.state = DeliveryState::Offline;
        result.detail = Some(error.to_string());
        return result;
    }
    let mut stream =
        match NetworkManager::connect_with_timeout(&result.target.ip, result.target.port) {
            Ok(stream) => stream,
            Err(_) => {
                result.state = DeliveryState::Offline;
                result.detail = Some("无法连接，请检查地址及对方是否正在接收。".into());
                return result;
            }
        };
    if NetworkManager::configure_connected_stream(&stream)
        .and_then(|()| NetworkManager::wait_for_protocol_ack(&mut stream))
        .is_err()
    {
        result.detail = Some("目标未接受连接，请确认 ClipShare 已开始接收。".into());
        return result;
    }

    let mut sequence = (start % u16::MAX as usize) as u16;
    deliver_frames(result.target, &mut stream, frames, start, &mut sequence)
}

pub(super) fn deliver_frames(
    target: SendTarget,
    stream: &mut TcpStream,
    frames: &[SendFrame],
    start: usize,
    sequence: &mut u16,
) -> Delivery {
    let mut result = Delivery {
        target,
        state: DeliveryState::Failed,
        acknowledged: start,
        total: frames.len(),
        detail: None,
        reconnect: false,
    };
    for frame in frames.iter().skip(start) {
        *sequence = sequence.wrapping_add(1).max(1);
        let delivered =
            NetworkManager::write_data_frame(stream, frame.kind, &frame.data, *sequence)
                .map_err(|_| ("写入连接失败，目标可能已断开。", true))
                .and_then(|()| wait_for_delivery(stream, *sequence));
        if let Err((error, reconnect)) = delivered {
            result.detail = Some(error.into());
            result.reconnect = reconnect;
            return result;
        }
        result.acknowledged += 1;
    }
    result.state = DeliveryState::Sent;
    result
}

fn wait_for_delivery(stream: &mut TcpStream, sequence: u16) -> Result<(), (&'static str, bool)> {
    let deadline = Instant::now() + MESSAGE_ACK_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() || stream.set_read_timeout(Some(remaining)).is_err() {
            return Err(("等待接收确认超时。", true));
        }
        let header = MessageHeader::from_reader(stream).map_err(|error| {
            if matches!(
                error.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            ) {
                ("等待接收确认超时。", true)
            } else {
                ("目标在返回确认前断开了连接。", true)
            }
        })?;
        if header.data_len != 0 {
            return Err(("目标正在发送内容，请将目标切换到接收模式。", true));
        }
        match (header.msg_type, header.sequence) {
            (TYPE_ACK, received) if received == sequence => return Ok(()),
            (TYPE_NACK, received) if received == sequence => {
                return Err(("接收端未能写入这次内容。", false))
            }
            _ => {}
        }
    }
}
