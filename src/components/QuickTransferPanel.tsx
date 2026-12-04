import { useEffect, useState } from 'react'
import { Channel, invoke } from '@tauri-apps/api/core'
import { getCurrentWebview } from '@tauri-apps/api/webview'
import { Button, Input, Modal, Switch } from 'antd'
import {
  CheckOutlined, ClockCircleOutlined, FolderOpenOutlined, InboxOutlined, SearchOutlined, SendOutlined,
} from '@ant-design/icons'
import { displayAddress, errorText, parseAddress } from '../connection'
import { useNearby } from '../nearby'
import { NearbyScanStatus, type RadarTransferPhase } from './NearbyScanStatus'
import { NearbyDeviceCard, NearbyDeviceList } from './NearbyDeviceCard'
import { RemoteDiscovery } from './RemoteDiscovery'
import { fileSize, progressPercent, QUICK_PORT, type QuickProgress, type useQuickTransfer } from '../quickTransfer'

type Transfer = ReturnType<typeof useQuickTransfer>
type OutgoingTransfer = { phase: 'starting' | RadarTransferPhase; progress?: QuickProgress }

function TransferFeedback({ label, detail, phase, percent, receiving }: {
  label: string
  detail?: string
  phase: 'pending' | 'moving' | 'complete'
  percent?: number
  receiving?: boolean
}) {
  const Icon = phase === 'complete' ? CheckOutlined : phase === 'pending' ? ClockCircleOutlined
    : receiving ? InboxOutlined : SendOutlined
  return (
    <div className="quick-feedback" data-phase={phase}>
      <span className="quick-feedback-icon" aria-hidden="true"><Icon /></span>
      <div className="quick-feedback-body">
        <strong role="status">{label}</strong>
        {detail && <span className="quick-feedback-detail">{detail}</span>}
        {percent !== undefined && (
          <div className="quick-feedback-track" role="progressbar" aria-label={label}
            aria-valuenow={percent} aria-valuemin={0} aria-valuemax={100}>
            <span className="quick-feedback-fill" style={{ width: `${percent}%` }} />
          </div>
        )}
      </div>
    </div>
  )
}

export function QuickTransferRequest({ incoming }: { incoming: Transfer['state']['incoming'] }) {
  const [error, setError] = useState('')
  const [deciding, setDeciding] = useState(false)
  const id = incoming?.id

  useEffect(() => { setError('') }, [id])

  const decide = async (accept: boolean) => {
    if (!incoming || deciding) return
    setDeciding(true)
    setError('')
    try {
      await invoke('decide_quick_transfer', { id: incoming.id, accept })
    } catch (cause) {
      setError(errorText(cause))
    } finally {
      setDeciding(false)
    }
  }

  return (
    <Modal
      open={incoming?.phase === 'waiting'}
      title="收到快传请求"
      okText="接收文件"
      cancelText="拒绝"
      confirmLoading={deciding}
      onOk={() => void decide(true)}
      onCancel={() => void decide(false)}
      centered
    >
      {incoming && <>
        <p className="quick-filename">{incoming.file.name}</p>
        <p className="hint">来自 {incoming.peer} · {fileSize(incoming.file.bytes)}</p>
      </>}
      {error && <p className="action-error" role="alert">{error}</p>}
    </Modal>
  )
}

export function QuickTransferPanel({ transfer, active }: { transfer: Transfer; active: boolean }) {
  const { state, refresh } = transfer
  const nearby = useNearby()
  const [path, setPath] = useState('')
  const [address, setAddress] = useState('')
  const [dragging, setDragging] = useState(false)
  const [changing, setChanging] = useState(false)
  const [receiveAddresses, setReceiveAddresses] = useState<string[]>([])
  const [outgoing, setOutgoing] = useState<OutgoingTransfer>()
  const [error, setError] = useState('')
  const { scan } = nearby
  const devices = nearby.devices.filter(device => device.quick_port)
  const target = parseAddress(address, QUICK_PORT)
  const selectedAddress = target && displayAddress(target)
  const selectedDevice = devices.find(device => `${device.ip}:${device.quick_port}` === selectedAddress)
  const selectedName = selectedDevice && (selectedDevice.name.trim() || 'ClipShare')
  const sending = outgoing !== undefined && outgoing.phase !== 'complete'

  useEffect(() => {
    if (!active) return
    void scan()
  }, [active, scan])

  useEffect(() => {
    if (!state.receiving) return
    let disposed = false
    void invoke<string[]>('get_local_addresses').then(addresses => {
      if (!disposed) setReceiveAddresses(addresses)
    }).catch(() => { if (!disposed) setReceiveAddresses([]) })
    return () => { disposed = true }
  }, [state.receiving])

  useEffect(() => {
    if (!active || sending) return
    let disposed = false
    let stop: (() => void) | undefined
    void getCurrentWebview().onDragDropEvent(({ payload }) => {
      if (disposed) return
      setDragging(payload.type === 'enter' || payload.type === 'over')
      if (payload.type !== 'drop' || !payload.paths.length) return
      setOutgoing(undefined)
      if (payload.paths.length === 1) {
        setError('')
        setPath(payload.paths[0])
      } else {
        setError('请一次拖入一个文件。')
      }
    }).then(unlisten => {
      if (disposed) unlisten()
      else stop = unlisten
    }).catch(() => undefined)
    return () => {
      disposed = true
      stop?.()
    }
  }, [active, sending])

  const send = async () => {
    if (!path.trim() || sending) return
    if (!target) {
      setError('请选择附近设备，或输入有效的快传地址。')
      return
    }
    setOutgoing({ phase: 'starting' })
    setError('')
    let listening = true
    try {
      const channel = new Channel<QuickProgress>(progress => {
        if (!listening) return
        const phase = progress.waiting ? 'waiting' : progress.sent === progress.total ? 'saving' : 'transferring'
        setOutgoing({ phase, progress })
      })
      await invoke('send_quick_file', { path: path.trim(), target, progress: channel })
      setOutgoing({ phase: 'complete' })
    } catch (cause) {
      setOutgoing(undefined)
      setError(errorText(cause))
    } finally {
      listening = false
    }
  }

  const selectAddress = (value: string) => {
    if (value === address) return
    setAddress(value)
    setOutgoing(undefined)
    setError('')
  }

  const setReceiving = async (enabled: boolean) => {
    setChanging(true)
    setError('')
    try {
      await invoke('set_quick_receiving', { enabled })
      await refresh()
    } catch (cause) {
      setError(errorText(cause))
    } finally {
      setChanging(false)
    }
  }

  const openFolder = () => { void invoke('open_quick_folder').catch(cause => setError(errorText(cause))) }
  const incoming = state.incoming
  const filename = path.split(/[\\/]/).pop()
  const sendLabel = {
    starting: '正在连接目标设备',
    waiting: '等待对方确认',
    transferring: '正在发送',
    saving: '等待对方保存',
    complete: '发送成功',
  }

  return (
    <section className="quick-panel" aria-label="文件快传">
      <header className="quick-heading">
        <div>
          <h2>文件快传</h2>
          <p className="hint">手动发送大文件，接收方确认后开始传输。</p>
        </div>
        <Button icon={<FolderOpenOutlined aria-hidden="true" />} onClick={openFolder}>接收目录</Button>
      </header>

      <div className="quick-grid">
        <section className="quick-card" aria-labelledby="quick-file-heading">
          <h3 id="quick-file-heading">发送文件</h3>
          <div className="quick-drop" data-dragging={dragging}>
            <InboxOutlined aria-hidden="true" />
            <span className="quick-filename" title={filename}>{filename || '拖入一个文件'}</span>
          </div>
          <label htmlFor="quick-path">文件路径</label>
          <Input id="quick-path" value={path} placeholder="也可以粘贴完整文件路径"
            readOnly={sending} spellCheck={false} autoComplete="off" onChange={event => {
              setPath(event.target.value)
              setOutgoing(undefined)
              setError('')
            }} />
          {outgoing && (
            <TransferFeedback
              label={sendLabel[outgoing.phase]}
              phase={outgoing.phase === 'complete' ? 'complete' : outgoing.phase === 'transferring' ? 'moving' : 'pending'}
              detail={outgoing.phase === 'complete' ? `${selectedName || selectedAddress} 已保存文件`
                : outgoing.progress && !outgoing.progress.waiting
                  ? `${fileSize(outgoing.progress.sent)} / ${fileSize(outgoing.progress.total)}`
                  : selectedName || selectedAddress || undefined}
              percent={outgoing.progress && !outgoing.progress.waiting
                ? progressPercent(outgoing.progress.sent, outgoing.progress.total) : undefined}
            />
          )}
        </section>

        <section className="quick-card" aria-labelledby="quick-dest-heading">
          <div className="quick-heading">
            <h3 id="quick-dest-heading">目标设备</h3>
            <Button size="small" icon={<SearchOutlined aria-hidden="true" />}
              disabled={sending || nearby.scanning} onClick={() => void scan()}>刷新附近</Button>
          </div>
          <RemoteDiscovery nearby={nearby} disabled={sending} />
          <NearbyScanStatus scanning={nearby.scanning} error={nearby.error} devices={devices}
            empty={!devices.length ? '让对方开启快传接收，或手动输入地址。' : ''}
            actionHint={selectedName ? `已选中 ${selectedName}` : '点击圆泡选择快传目标'}
            transferPhase={outgoing?.phase === 'starting' ? undefined : outgoing?.phase}
            getAction={device => {
              const target = `${device.ip}:${device.quick_port}`
              return {
                label: `选择 ${device.name.trim() || 'ClipShare'}`,
                selected: selectedAddress === target,
                disabled: sending,
                onActivate: () => selectAddress(target),
              }
            }} />
          <NearbyDeviceList count={devices.length}>
            {devices.map(device => {
              const target = device.ip + ':' + device.quick_port
              return <NearbyDeviceCard key={target} name={device.name.trim() || 'ClipShare'} address={target}
                selected={selectedAddress === target} disabled={sending} onChoose={() => selectAddress(target)} />
            })}
          </NearbyDeviceList>
          <label htmlFor="quick-address">快传地址</label>
          <Input id="quick-address" value={address} placeholder="例如 192.168.1.42:9528"
            readOnly={sending} spellCheck={false} autoComplete="off" onChange={event => selectAddress(event.target.value)} />
        </section>
      </div>

      <div className="quick-actions">
        {sending && <Button onClick={() => void invoke('cancel_quick_send').catch(cause => setError(errorText(cause)))}>取消发送</Button>}
        <Button type="primary" icon={<SendOutlined aria-hidden="true" />} loading={sending}
          disabled={!path.trim() || !address.trim()} onClick={() => void send()}>发送文件</Button>
      </div>
      {error && <p className="action-error" role="alert">{error}</p>}

      <section className="quick-card quick-receiving" aria-labelledby="quick-receive-heading">
        <div className="quick-heading">
          <h3 id="quick-receive-heading">快传接收</h3>
          <Switch aria-label="开启快传接收" checked={state.receiving} loading={changing} onChange={enabled => void setReceiving(enabled)} />
        </div>
        <p className="hint">开启后可在同一局域网被发现，每次接收都需确认。端口 {QUICK_PORT}。</p>
        {state.receiving && receiveAddresses.length > 0 && (
          <p className="hint">本机快传地址 {receiveAddresses.map(ip => `${ip}:${QUICK_PORT}`).join(' · ')}</p>
        )}
        {incoming && incoming.phase !== 'waiting' && <div className="quick-receipt">
          <strong className="quick-filename">{incoming.file.name}</strong>
          {incoming.phase === 'receiving' && <TransferFeedback
            receiving label="正在接收" phase="moving"
            detail={`${fileSize(incoming.received)} / ${fileSize(incoming.file.bytes)}`}
            percent={progressPercent(incoming.received, incoming.file.bytes)}
          />}
          {incoming.phase === 'complete' && <TransferFeedback label="接收成功" phase="complete" detail="文件已保存到接收目录" />}
          {incoming.phase === 'declined' && <p className="hint" role="status">已拒绝接收</p>}
          {incoming.phase === 'failed' && <p className="action-error" role="alert">{incoming.detail ?? '接收失败'}</p>}
        </div>}
      </section>
    </section>
  )
}
