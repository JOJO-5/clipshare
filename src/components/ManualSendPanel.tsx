import { useState } from 'react'
import { Button, Checkbox, Input } from 'antd'
import { CloseOutlined, EditOutlined, PauseOutlined, PlayCircleOutlined, SendOutlined } from '@ant-design/icons'
import { Channel, invoke } from '@tauri-apps/api/core'
import { errorText, parseAddress, type SendTarget } from '../connection'
import type { PushController } from '../push'

interface Props {
  initialTargets: SendTarget[]
  push: PushController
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

const pushStatus = {
  connecting: '连接中',
  connected: '已连接',
  reconnecting: '重连中',
}

export function ManualSendPanel({ initialTargets, push, ready, connectionAvailable, busy, onBusyChange, onActivate }: Props) {
  const [targets, setTargets] = useState(initialTargets)
  const [selected, setSelected] = useState<string[]>([])
  const [draft, setDraft] = useState('')
  const [name, setName] = useState('')
  const [editing, setEditing] = useState<string>()
  const [paused, setPaused] = useState(false)
  const [error, setError] = useState('')
  const [report, setReport] = useState<Pick<SendReport, 'batch_id' | 'label'>>()
  const [deliveries, setDeliveries] = useState<Record<string, Delivery>>({})
  const [pending, setPending] = useState<string[]>([])

  const active = push.state.active
  const peerByAddress = new Map(push.state.peers.map(peer => [addressOf(peer.target), peer]))
  const selectedAddresses = active ? [...peerByAddress.keys()] : selected
  const online = push.state.peers.filter(peer => peer.phase === 'connected').length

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
    const saved = { ...target, name: name.trim() }
    const next = editing ? targets.map(item => addressOf(item) === editing ? saved : item) : [...targets, saved]
    if (await save(next)) clearDraft()
  }

  const clearDraft = () => {
    setDraft('')
    setName('')
    setEditing(undefined)
  }

  const changePush = async (command: 'start_push' | 'set_push_targets' | 'pause_push', addresses?: string[]) => {
    setError('')
    onBusyChange(true)
    try {
      await push.change(command, addresses && targets.filter(target => addresses.includes(addressOf(target))))
      if (addresses) setSelected(addresses)
      if (command === 'pause_push') {
        setSelected(selectedAddresses)
        setPaused(true)
      }
    } catch (cause) {
      setError(errorText(cause))
    } finally {
      onBusyChange(false)
    }
  }

  const chooseTarget = (address: string, checked: boolean) => {
    const next = checked ? [...selectedAddresses, address] : selectedAddresses.filter(key => key !== address)
    if (active) void changePush('set_push_targets', next)
    else setSelected(next)
  }

  const send = async (retry?: SendTarget) => {
    const destinations = retry ? [retry] : targets.filter(target => selected.includes(addressOf(target)))
    if (busy || active || !ready || destinations.length === 0 || (retry && !report)) return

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
        <p className="hint">保存常用接收设备，勾选后可自动推送或单次发送。</p>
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
      <div className="send-panel-heading">
        <h3 id="send-heading">接收设备</h3>
        {active && <span className="send-online">{online}/{selectedAddresses.length} 台已连接</span>}
      </div>
      <div className="send-address-form">
        <Input
          className="send-name-input"
          aria-label="设备名称"
          placeholder="名称（选填）"
          maxLength={32}
          value={name}
          onChange={event => setName(event.target.value)}
          onPressEnter={() => void addTarget()}
          disabled={busy}
        />
        <Input
          aria-label="接收地址"
          placeholder="IP 或主机名:端口"
          value={draft}
          onChange={event => { setDraft(event.target.value); setError('') }}
          onPressEnter={() => void addTarget()}
          disabled={busy}
          readOnly={Boolean(editing)}
          autoComplete="off"
          spellCheck={false}
        />
        <Button disabled={busy || !draft.trim()} onClick={() => void addTarget()}>{editing ? '保存名称' : '添加设备'}</Button>
        {editing && <Button type="text" aria-label="取消编辑" icon={<CloseOutlined />} onClick={clearDraft} disabled={busy} />}
      </div>
      {targets.length === 0 ? (
        <p className="hint">先在目标设备开启「多设备接收」，再添加它的连接地址。</p>
      ) : (
        <ul className="send-targets">
          {targets.map(target => {
            const address = addressOf(target)
            const label = target.name || address
            const result = active ? undefined : deliveries[address]
            const waiting = pending.includes(address)
            const peer = peerByAddress.get(address)
            const detail = peer?.detail ?? result?.detail
            return (
              <li key={address} className="send-target">
                <Checkbox checked={selectedAddresses.includes(address)} disabled={busy}
                  onChange={event => chooseTarget(address, event.target.checked)}
                >
                  {target.name && <span className="send-target-name" title={target.name}>{target.name}</span>}
                  <span className="send-target-address" data-named={Boolean(target.name)} title={address}>{address}</span>
                </Checkbox>
                <div className="send-target-actions">
                  <span aria-live="polite">
                    {peer && <span className="send-status" data-state={peer.phase}>
                      {pushStatus[peer.phase]}{peer.phase === 'connected' && peer.delivered > 0 && ` · 已推送 ${peer.delivered}`}
                    </span>}
                    {(waiting || result) && (
                      <span className="send-status" data-state={waiting ? undefined : result?.state}>
                        {waiting ? '发送中' : result && deliveryStatus[result.state]}
                      </span>
                    )}
                  </span>
                  {result && result.state !== 'sent' && !waiting && report && (
                    <Button size="small" disabled={busy} onClick={() => void send(target)}>重试</Button>
                  )}
                  <Button size="small" type="text" disabled={busy} aria-label={`编辑 ${label} 的名称`}
                    icon={<EditOutlined aria-hidden="true" />}
                    onClick={() => { setEditing(address); setDraft(address); setName(target.name ?? '') }}
                  />
                  <Button size="small" type="text" disabled={busy} aria-label={`移除 ${label}`}
                    icon={<CloseOutlined aria-hidden="true" />}
                    onClick={() => {
                      if (editing === address) clearDraft()
                      void save(targets.filter(item => item !== target))
                    }}
                  />
                </div>
                {detail && !waiting && (
                  <p className="hint send-target-detail">
                    {result && result.acknowledged > 0 && `已确认 ${result.acknowledged}/${result.total}。 `}{detail}
                  </p>
                )}
              </li>
            )
          })}
        </ul>
      )}
      {(error || push.state.error) && <p className="action-error" role="alert">{error || push.state.error}</p>}
      <div className="send-actions">
        <span className="hint" aria-live="polite">
          {active ? '复制新内容即可推送' : `${paused ? '已暂停 · ' : ''}已选 ${selectedAddresses.length} 台${report ? ` · 上次发送 ${report.label}` : ''}`}
        </span>
        <div className="send-controls">
          {active ? (
            <Button icon={<PauseOutlined aria-hidden="true" />} disabled={busy} onClick={() => void changePush('pause_push')}>
              暂停推送
            </Button>
          ) : (
            <>
              <Button icon={<SendOutlined aria-hidden="true" />} disabled={busy || !selectedAddresses.length} onClick={() => void send()}>
                发送剪贴板
              </Button>
              <Button type="primary" icon={<PlayCircleOutlined aria-hidden="true" />} disabled={busy || !selectedAddresses.length}
                onClick={() => void changePush('start_push', selectedAddresses)}
              >
                连接并开始推送
              </Button>
            </>
          )}
        </div>
      </div>
    </section>
  )
}
