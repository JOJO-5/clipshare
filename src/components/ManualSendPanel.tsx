import { useState } from 'react'
import { Button, Checkbox, Input } from 'antd'
import { CloseOutlined, SendOutlined } from '@ant-design/icons'
import { Channel, invoke } from '@tauri-apps/api/core'
import { errorText, parseAddress, type SendTarget } from '../connection'

interface Props {
  initialTargets: SendTarget[]
  ready: boolean
  connectionAvailable: boolean
  busy: boolean
  onBusyChange: (busy: boolean) => void
  onActivate: () => void
}

type Delivery = {
  target: SendTarget
  state: 'sent' | 'offline' | 'failed'
  acknowledged: number
  total: number
  detail?: string
}

type SendReport = { batch_id: number; label: string; deliveries: Delivery[] }

const deliveryStatus = {
  sent: '已发送',
  offline: '未连通',
  failed: '发送失败',
}

function addressOf(target: SendTarget) {
  const host = target.ip.replace(/^\[|\]$/g, '')
  return (host.includes(':') ? `[${host}]` : host) + ':' + target.port
}

export function ManualSendPanel({ initialTargets, ready, connectionAvailable, busy, onBusyChange, onActivate }: Props) {
  const [targets, setTargets] = useState(initialTargets)
  const [selected, setSelected] = useState<string[]>([])
  const [draft, setDraft] = useState('')
  const [error, setError] = useState('')
  const [report, setReport] = useState<Pick<SendReport, 'batch_id' | 'label'>>()
  const [deliveries, setDeliveries] = useState<Record<string, Delivery>>({})
  const [pending, setPending] = useState<string[]>([])

  const save = async (next: SendTarget[]) => {
    setError('')
    onBusyChange(true)
    try {
      const saved = await invoke<SendTarget[]>('save_send_targets', { targets: next })
      setTargets(saved)
      setSelected(previous => previous.filter(key => saved.some(target => addressOf(target) === key)))
      setDeliveries(previous => Object.fromEntries(saved.flatMap(target => {
        const address = addressOf(target)
        return previous[address] ? [[address, previous[address]]] : []
      })))
      return true
    } catch (cause) {
      setError(errorText(cause))
      return false
    } finally {
      onBusyChange(false)
    }
  }

  const addTarget = async () => {
    if (busy) return
    const target = parseAddress(draft)
    if (!target) {
      setError('请输入接收地址，例如 192.168.1.42:9527。')
      return
    }
    if (await save([...targets, target])) setDraft('')
  }

  const chooseTarget = (address: string, checked: boolean) => {
    setSelected(previous => checked ? [...previous, address] : previous.filter(key => key !== address))
  }

  const send = async (retry?: SendTarget) => {
    const destinations = retry ? [retry] : targets.filter(target => selected.includes(addressOf(target)))
    if (busy || !ready || destinations.length === 0 || (retry && !report)) return

    setError('')
    onBusyChange(true)
    setPending(destinations.map(addressOf))
    const received: Record<string, Delivery> = {}
    let listening = true
    const progress = new Channel<Delivery>(delivery => {
      if (!listening) return
      const address = addressOf(delivery.target)
      received[address] = delivery
      setPending(previous => previous.filter(key => key !== address))
      setDeliveries(previous => retry ? { ...previous, [address]: delivery } : { ...received })
    })
    try {
      if (retry && report) {
        const delivery = await invoke<Delivery>('retry_send_to_device', { target: retry, batchId: report.batch_id, progress })
        setDeliveries(previous => ({ ...previous, [addressOf(delivery.target)]: delivery }))
      } else {
        const result = await invoke<SendReport>('send_clipboard_to_devices', { targets: destinations, progress })
        setReport(result)
        setDeliveries(Object.fromEntries(result.deliveries.map(delivery => [addressOf(delivery.target), delivery])))
      }
    } catch (cause) {
      setError(errorText(cause))
    } finally {
      listening = false
      setPending([])
      onBusyChange(false)
    }
  }

  if (!ready) {
    return (
      <section className="manual-send-panel" aria-labelledby="send-heading">
        <h3 id="send-heading">多设备发送</h3>
        <p className="hint">切换后可保存并勾选接收设备，点「发送剪贴板」才会传输。</p>
        <div>
          <Button type="primary" onClick={onActivate} loading={busy} disabled={!connectionAvailable}>
            切换到多设备发送
          </Button>
        </div>
      </section>
    )
  }

  return (
    <section className="manual-send-panel" aria-labelledby="send-heading">
      <h3 id="send-heading">接收设备</h3>
      <div className="send-address-form">
        <Input
          aria-label="接收地址"
          placeholder="例如 192.168.1.42:9527"
          value={draft}
          onChange={event => { setDraft(event.target.value); setError('') }}
          onPressEnter={() => void addTarget()}
          disabled={busy}
          autoComplete="off"
          spellCheck={false}
        />
        <Button disabled={busy || !draft.trim()} onClick={() => void addTarget()}>添加地址</Button>
      </div>
      {targets.length === 0 ? (
        <p className="hint">先在目标设备开启「多设备接收」，再添加它的连接地址。</p>
      ) : (
        <ul className="send-targets">
          {targets.map(target => {
            const address = addressOf(target)
            const result = deliveries[address]
            const waiting = pending.includes(address)
            return (
              <li key={address} className="send-target">
                <Checkbox checked={selected.includes(address)} disabled={busy}
                  onChange={event => chooseTarget(address, event.target.checked)}
                >
                  <span className="send-target-address">{address}</span>
                </Checkbox>
                <div className="send-target-actions">
                  <span aria-live="polite">
                    {(waiting || result) && (
                      <span className="send-status" data-state={waiting ? undefined : result?.state}>
                        {waiting ? '发送中' : result && deliveryStatus[result.state]}
                      </span>
                    )}
                  </span>
                  {result && result.state !== 'sent' && !waiting && report && (
                    <Button size="small" disabled={busy} onClick={() => void send(target)}>重试</Button>
                  )}
                  <Button size="small" type="text" disabled={busy} aria-label={`移除 ${address}`}
                    icon={<CloseOutlined aria-hidden="true" />}
                    onClick={() => void save(targets.filter(item => item !== target))}
                  />
                </div>
                {result?.detail && !waiting && (
                  <p className="hint send-target-detail">
                    {result.acknowledged > 0 && `已确认 ${result.acknowledged}/${result.total}。 `}{result.detail}
                  </p>
                )}
              </li>
            )
          })}
        </ul>
      )}
      {error && <p className="action-error" role="alert">{error}</p>}
      <div className="send-actions">
        <span className="hint" aria-live="polite">
          已选 {selected.length} 台{report && ` · 上次发送：${report.label}`}
        </span>
        <Button type="primary" icon={<SendOutlined aria-hidden="true" />} disabled={busy || selected.length === 0}
          onClick={() => void send()}
        >
          发送剪贴板
        </Button>
      </div>
    </section>
  )
}
