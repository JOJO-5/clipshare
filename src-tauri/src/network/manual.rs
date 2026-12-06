use std::time::Instant;

use crate::config::SendTarget;

use super::*;

pub(crate) struct SendFrame {
    pub kind: u8,
    pub data: Vec<u8>,
}

pub(crate) fn read_file_frame(path: &Path, remaining: usize, limit: usize) -> Result<Vec<u8>, String> {
    let filename = path.file_name().and_then(|name| name.to_str()).ok_or("文件名无效。")?;
    let file = std::fs::File::open(path).map_err(|_| format!("无法读取文件 {filename}。"))?;
    let stat = file.metadata().map_err(|_| format!("无法读取文件 {filename}。"))?;
    if !stat.is_file() {
        return Err(format!("请复制文件后发送，{filename} 不是普通文件。"));
    }
    let mut data = FileMetadata { filename: filename.to_string(), file_size: stat.len() }.to_bytes();
    let total = (data.len() as u64).saturating_add(stat.len());
    if total > remaining as u64 {
        return Err(clipboard_limit_error(limit));
    }
    data.try_reserve_exact(stat.len() as usize + 1)
        .map_err(|_| "内存不足，无法准备剪贴板文件。请使用文件快传。")?;
    file.take(stat.len() + 1)
        .read_to_end(&mut data)
        .map_err(|_| format!("读取文件 {filename} 失败。"))?;
    if data.len() as u64 != total {
        return Err(format!("文件 {filename} 在读取时已发生变化，请重新发送。"));
    }
    Ok(data)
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
                return Err(("接收端拒绝了内容，请检查对方的剪贴板同步上限和接收状态。", false))
            }
            _ => {}
        }
    }
}
