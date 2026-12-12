import { GlassFolder, FileGlyph } from './TransferArt'
import { Fragment, useEffect, useState } from 'react'
import { Button, Dropdown, Modal } from 'antd'
import { ArrowDownOutlined, ArrowUpOutlined, ExclamationOutlined, InfoOutlined, MoreOutlined, SwapOutlined } from '@ant-design/icons'
import { Channel, invoke } from '@tauri-apps/api/core'
import { displayAddress, errorText, type SendTarget } from '../connection'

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
  batch?: string
  file_id?: number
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

type RetryableBatch = { batch_id: number; targets: SendTarget[] }

export function LogPanel({ logs, onClear, canRetry }: {
  logs: LogEntry[]
  onClear: () => Promise<void>
  canRetry: boolean
}) {
  const [showDiagnostics, setShowDiagnostics] = useState(false)
  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')
  const [copying, setCopying] = useState<number>()
  const [retrying, setRetrying] = useState<string>()
  const [retryable, setRetryable] = useState<RetryableBatch | null>(null)
  const [modal, modalContext] = Modal.useModal()
  const entries = (showDiagnostics ? [...logs] : logs.filter(entry => entry.type !== 'info')).reverse()
  const destinations = new Map<string, Map<string, LogEntry>>()
  for (const entry of entries) {
    if (!entry.batch || !entry.destination) continue
    const batch = destinations.get(entry.batch) ?? new Map<string, LogEntry>()
    if (!batch.has(entry.destination)) batch.set(entry.destination, entry)
    destinations.set(entry.batch, batch)
  }
  const today = new Date()
  const yesterday = new Date(today)
  yesterday.setDate(today.getDate() - 1)
  let previousDay = ''
  const renderedBatches = new Set<string>()
  const oldestCopyId = logs.reduce((oldest, entry) => Math.max(oldest, entry.oldest_copy_id ?? 0), 0)
  const latestManual = entries.find(entry => entry.batch?.startsWith('manual-'))

  useEffect(() => {
    if (!canRetry || !latestManual) return
    let current = true
    void invoke<RetryableBatch | null>('get_retryable_batch').then(value => {
      if (current) setRetryable(value)
    }).catch(() => { if (current) setRetryable(null) })
    return () => { current = false }
  }, [canRetry, latestManual])

  const retryDelivery = async (batchId: number, target: SendTarget) => {
    setError('')
    setNotice('')
    setRetrying(displayAddress(target))
    try {
      const progress = new Channel(() => undefined)
      await invoke('retry_send_to_device', { batchId, target, progress })
    } catch (cause) {
      setError(errorText(cause))
      setRetryable(null)
    } finally {
      setRetrying(undefined)
    }
  }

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

  const revealFile = async (id: number) => {
    setError('')
    setNotice('')
    try {
      await invoke('reveal_received_file', { id })
    } catch (cause) {
      setError(errorText(cause))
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
          <Dropdown trigger={['click']} menu={{ items: [
            { key: 'toggle', label: showDiagnostics ? '隐藏诊断' : '显示诊断', onClick: () => setShowDiagnostics(value => !value) },
            { key: 'copy', label: '复制诊断摘要', disabled: !logs.length, onClick: () => void copyDiagnostics() },
            { type: 'divider' },
            { key: 'clear', label: '清空本次记录', danger: true, disabled: !logs.length, onClick: () => void clear() },
          ] }}>
            <Button icon={<MoreOutlined />}>{showDiagnostics ? '诊断已开启' : '更多'}</Button>
          </Dropdown>
        </div>
      </div>
      {error && <p role="alert" className="action-error">{error}</p>}
      {notice && <p role="status" className="hint">{notice}</p>}
      {entries.length ? (
        <ul className="log-list">
          {entries.map((entry, index) => {
            if (entry.batch && renderedBatches.has(entry.batch)) return null
            const date = new Date(entry.time)
            const day = date.toDateString()
            const dayLabel = day === previousDay ? undefined : day === today.toDateString() ? '今天'
              : day === yesterday.toDateString() ? '昨天' : isNaN(date.valueOf()) ? '其他' : date.toLocaleDateString('zh-CN')
            previousDay = day
            const heading = dayLabel && <li className="log-day"><h3>{dayLabel}</h3></li>
            if (entry.batch) {
              renderedBatches.add(entry.batch)
              const deliveries = Array.from(destinations.get(entry.batch)?.values() ?? [])
              const sent = deliveries.filter(delivery => delivery.type === 'send').length
              const failed = deliveries.length - sent
              const label = entry.batch.startsWith('push-') ? '自动推送' : '单次发送'
              return (
                <Fragment key={entry.batch}>
                {heading}
                <li className="log-entry">
                  <span className="log-icon" data-kind={failed ? 'error' : 'send'} aria-hidden="true"><ArrowUpOutlined /></span>
                  <details className="log-entry-body log-batch">
                    <summary>
                      <span>{label} <span className="log-source">{sent} 台已送达{failed > 0 && ` · ${failed} 台失败`}</span></span>
                      <time dateTime={entry.time}>{formatLogTime(entry.time)}</time>
                    </summary>
                    <ul className="log-batch-devices">
                      {deliveries.map(delivery => {
                        const batch = canRetry && retryable && entry.batch === `manual-${retryable.batch_id}` ? retryable : null
                        const target = delivery.type === 'error' && batch?.targets.find(target => displayAddress(target) === delivery.destination)
                        return <li key={delivery.destination}>
                          <span className="log-kind" data-kind={delivery.type}>{actions[delivery.type]}</span>
                          <span>{delivery.destination}</span>
                          {delivery.type === 'error' && <span className="hint">{delivery.content}</span>}
                          {target && batch && <Button size="small"
                            loading={retrying === delivery.destination} disabled={retrying !== undefined}
                            onClick={() => void retryDelivery(batch.batch_id, target)}>重试此设备</Button>}
                        </li>
                      })}
                    </ul>
                  </details>
                </li>
                </Fragment>
              )
            }
            const Direction = directionIcons[entry.type] ?? SwapOutlined
            const copyId = entry.copy_id
            return (
              <Fragment key={entry.time + entry.type + ':' + (entries.length - index)}>
              {heading}
              <li className="log-entry">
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
                    <p>{entry.dataType === 'file' && <FileGlyph name={entry.content || ''} />} {entry.content}</p>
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
                  {entry.file_id !== undefined && (
                    <Button size="small" className="log-copy" onClick={() => void revealFile(entry.file_id!)}>
                      打开文件位置
                    </Button>
                  )}
                </div>
              </li>
              </Fragment>
            )
          })}
        </ul>
      ) : (
        <div className="log-empty">
          <GlassFolder />
          <p>{showDiagnostics ? '暂无记录' : '暂无传输记录'}</p>
          <p className="hint">连接后，复制文本、图片或文件即可同步。</p>
        </div>
      )}
    </section>
  )
}
