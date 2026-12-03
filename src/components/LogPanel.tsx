import { useState } from 'react'
import { Button, Modal } from 'antd'
import { ArrowDownOutlined, ArrowUpOutlined, ExclamationOutlined, InfoOutlined, SwapOutlined } from '@ant-design/icons'
import { invoke } from '@tauri-apps/api/core'
import { errorText } from '../connection'

export interface LogEntry {
  time: string
  type: string
  dataType: string
  content: string
  size: number
  source?: string
  destination?: string
  copy_id?: number
  oldest_copy_id?: number
}

const timeFormatter = new Intl.DateTimeFormat('zh-CN', {
  hour: '2-digit', minute: '2-digit', second: '2-digit', hour12: false,
})

export function formatLogTime(iso: string) {
  const date = new Date(iso)
  return Number.isNaN(date.valueOf()) ? iso : timeFormatter.format(date)
}

const kinds: Record<string, string> = { text: '文本', image: '图片', file: '文件', wechat: '微信消息' }
const actions: Record<string, string> = { send: '已发送', recv: '已接收', error: '失败', info: '诊断' }
const directionIcons: Record<string, typeof SwapOutlined> = {
  send: ArrowUpOutlined, recv: ArrowDownOutlined, error: ExclamationOutlined, info: InfoOutlined,
}

function formatSize(bytes: number) {
  if (bytes < 1024) return bytes + ' B'
  if (bytes < 1024 * 1024) return (bytes / 1024).toFixed(1) + ' KB'
  return (bytes / 1024 / 1024).toFixed(1) + ' MB'
}

export function LogPanel({ logs, onClear }: { logs: LogEntry[]; onClear: () => Promise<void> }) {
  const [showDiagnostics, setShowDiagnostics] = useState(false)
  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')
  const [copying, setCopying] = useState<number>()
  const [modal, modalContext] = Modal.useModal()
  const entries = (showDiagnostics ? [...logs] : logs.filter(entry => entry.type !== 'info')).reverse()
  const oldestCopyId = logs.reduce((oldest, entry) => Math.max(oldest, entry.oldest_copy_id ?? 0), 0)

  const copyReceived = async (id: number) => {
    setError('')
    setNotice('')
    setCopying(id)
    try {
      await invoke('copy_received_clipboard', { id })
      setNotice('已重新复制到本机剪贴板')
    } catch (cause) {
      setError('复制失败。' + errorText(cause))
    } finally {
      setCopying(undefined)
    }
  }

  const copyDiagnostics = async () => {
    setError('')
    setNotice('')
    try {
      const text = logs.map(({ time, type, dataType, size, content }) => {
        const wechat = /^wechat(?:-|$)/.test(dataType)
        const detail = !wechat && (type === 'info' || type === 'error') ? content : undefined
        return JSON.stringify({ time, type, dataType, size, detail })
      }).join('\n')
      await invoke('copy_local_text', { text })
      setNotice('已复制诊断摘要，剪贴板预览和微信内容已省略')
    } catch (cause) {
      setError('复制失败。' + errorText(cause))
    }
  }

  const clear = async () => {
    const confirmed = await modal.confirm({
      title: '清空本次记录？',
      content: '磁盘中的诊断日志会保留。',
      okText: '清空',
      okButtonProps: { danger: true },
      cancelText: '取消',
      centered: true,
    })
    if (!confirmed) return
    setError('')
    setNotice('')
    try {
      await onClear()
      setNotice('已清空本次记录')
    } catch (cause) {
      setError('清空失败。' + errorText(cause))
    }
  }

  return (
    <section className="log-panel" aria-label="传输记录">
      {modalContext}
      <div className="log-header">
        <h2>传输记录</h2>
        <div className="log-toolbar">
          <Button
            size="small"
            aria-pressed={showDiagnostics}
            onClick={() => setShowDiagnostics(value => !value)}
          >
            {showDiagnostics ? '隐藏诊断' : '显示诊断'}
          </Button>
          <Button size="small" disabled={!logs.length} onClick={() => void copyDiagnostics()}>
            复制诊断摘要
          </Button>
        </div>
      </div>
      {error && <p role="alert" className="action-error">{error}</p>}
      {notice && <p role="status" className="hint">{notice}</p>}
      {entries.length ? (
        <ul className="log-list">
          {entries.map((entry, index) => {
            const Direction = directionIcons[entry.type] ?? SwapOutlined
            const copyId = entry.copy_id
            return (
              <li className="log-entry" key={entry.time + entry.type + ':' + (entries.length - index)}>
                <span className="log-icon" data-kind={entry.type} aria-hidden="true"><Direction /></span>
                <div className="log-entry-body">
                  <div className="log-entry-heading">
                    <div className="log-meta">
                      <span className="log-kind" data-kind={entry.type}>
                        {actions[entry.type] ?? '记录'}{kinds[entry.dataType] ? ' · ' + kinds[entry.dataType] : ''}
                      </span>
                      {entry.source && <span className="log-source">来自 {entry.source}</span>}
                      {entry.destination && <span className="log-source">发往 {entry.destination}</span>}
                    </div>
                    <time dateTime={entry.time}>{formatLogTime(entry.time)}</time>
                  </div>
                  <div className="log-payload">
                    <p>{entry.content}</p>
                    {entry.size > 0 && <span className="log-size">{formatSize(entry.size)}</span>}
                  </div>
                  {copyId !== undefined && copyId >= oldestCopyId && (
                    <Button
                      size="small"
                      className="log-copy"
                      loading={copying === copyId}
                      disabled={copying !== undefined && copying !== copyId}
                      onClick={() => void copyReceived(copyId)}
                    >
                      重新复制
                    </Button>
                  )}
                </div>
              </li>
            )
          })}
        </ul>
      ) : (
        <div className="log-empty">
          <span className="log-icon" aria-hidden="true"><SwapOutlined /></span>
          <p>{showDiagnostics ? '暂无记录' : '暂无传输记录'}</p>
          <p className="hint">连接后，复制文本、图片或文件即可同步。</p>
        </div>
      )}
      <div className="log-footer">
        <Button size="small" disabled={!logs.length} onClick={() => void clear()}>清空本次记录</Button>
      </div>
    </section>
  )
}
