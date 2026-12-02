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
}

pub(crate) fn send_frames(target: SendTarget, frames: &[SendFrame], start: usize) -> Delivery {
    let mut result = Delivery {
        target,
        state: DeliveryState::Failed,
        acknowledged: start,
        total: frames.len(),
        detail: None,
    };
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

    for (index, frame) in frames.iter().enumerate().skip(start) {
        let sequence = (index % u16::MAX as usize + 1) as u16;
        let delivered =
            NetworkManager::write_data_frame(&mut stream, frame.kind, &frame.data, sequence)
                .map_err(|_| "写入连接失败，目标可能已断开。")
                .and_then(|()| wait_for_delivery(&mut stream, sequence));
        if let Err(error) = delivered {
            result.detail = Some(error.into());
            return result;
        }
        result.acknowledged += 1;
    }
    result.state = DeliveryState::Sent;
    result
}

fn wait_for_delivery(stream: &mut TcpStream, sequence: u16) -> Result<(), &'static str> {
    let deadline = Instant::now() + MESSAGE_ACK_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() || stream.set_read_timeout(Some(remaining)).is_err() {
            return Err("等待接收确认超时。");
        }
        let header = MessageHeader::from_reader(stream).map_err(|error| {
            if matches!(
                error.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            ) {
                "等待接收确认超时。"
            } else {
                "目标在返回确认前断开了连接。"
            }
        })?;
        if header.data_len != 0 {
            return Err("目标正在发送内容，请将目标切换到接收模式。");
        }
        match (header.msg_type, header.sequence) {
            (TYPE_ACK, received) if received == sequence => return Ok(()),
            (TYPE_NACK, received) if received == sequence => {
                return Err("目标未能写入收到的内容。")
            }
            _ => {}
        }
    }
}
