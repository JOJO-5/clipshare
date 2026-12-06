import { CheckOutlined } from '@ant-design/icons'
import type { ConnectionSnapshot } from '../connection'
import type { PushSnapshot } from '../push'

export type ConnectionPresentation = {
  phase: 'idle' | 'waiting' | 'connecting' | 'reconnecting' | 'connected' | 'paused' | 'error'
  label: string
}

export function connectionPresentation(connection: ConnectionSnapshot | null, error: boolean, push: PushSnapshot): ConnectionPresentation {
  if (error) return { phase: 'error', label: '状态读取失败' }
  if (push.active) {
    const online = push.peers.filter(peer => peer.phase === 'connected').length
    const total = push.peers.length
    if (push.paused) return { phase: 'paused', label: `推送已暂停 · ${online} 台保持连接` }
    if (!total) return { phase: 'waiting', label: '推送开启 · 未选设备' }
    if (online) return { phase: 'connected', label: `自动推送 · ${online}/${total} 台已连接` }
    if (push.peers.some(peer => peer.phase === 'connecting')) return { phase: 'connecting', label: '正在连接接收设备' }
    return { phase: 'reconnecting', label: '接收设备重连中' }
  }
  if (!connection) return { phase: 'idle', label: '读取连接状态…' }
  if (connection.endpoint?.role === 'sender') return { phase: 'idle', label: '推送未开启' }
  if (connection.status === 'disconnected') return { phase: 'idle', label: '已断开' }
  if (connection.endpoint?.role === 'receiver') {
    return connection.status === 'connected'
      ? { phase: 'connected', label: `接收中 · ${connection.peer_count} 台设备` }
      : { phase: 'waiting', label: '等待发送设备' }
  }
  if (connection.status === 'connected') return { phase: 'connected', label: '已连接 · 复制即可发送' }
  if (connection.endpoint?.role === 'server') return { phase: 'waiting', label: '等待另一台设备连接' }
  if (connection.reason.startsWith('connect failed')) return { phase: 'reconnecting', label: '连接失败 · 正在重试' }
  if (connection.reason.includes('retrying')) return { phase: 'reconnecting', label: '连接中断 · 正在重试' }
  return { phase: 'connecting', label: '正在连接…' }
}

export function StatusIndicator({ status }: { status: ConnectionPresentation }) {
  return (
    <span className="connection-status" data-state={status.phase} role="status">
      <span key={status.phase} className="status-dot" aria-hidden="true">
        {status.phase === 'connected' && <CheckOutlined />}
      </span>
      {status.label}
    </span>
  )
}
