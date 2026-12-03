import { useEffect, useState } from 'react'
import { Channel, invoke } from '@tauri-apps/api/core'
import { getCurrentWebview } from '@tauri-apps/api/webview'
import { Button, Input, Modal, Progress, Switch } from 'antd'
import { FolderOpenOutlined, InboxOutlined, SearchOutlined, SendOutlined } from '@ant-design/icons'
import { errorText, parseAddress } from '../connection'
import { useNearby } from '../nearby'
import { NearbyScanStatus } from './NearbyScanStatus'
import { NearbyDeviceCard, NearbyDeviceList } from './NearbyDeviceCard'
import { RemoteDiscovery } from './RemoteDiscovery'
import { fileSize, progressPercent, QUICK_PORT, type QuickProgress, type useQuickTransfer } from '../quickTransfer'

type Transfer = ReturnType<typeof useQuickTransfer>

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
  const [sending, setSending] = useState(false)
  const [changing, setChanging] = useState(false)
  const [receiveAddresses, setReceiveAddresses] = useState<string[]>([])
  const [progress, setProgress] = useState<QuickProgress>()
  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')
  const { scan } = nearby
  const devices = nearby.devices.filter(device => device.quick_port)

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
      setNotice('')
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
    const target = parseAddress(address, QUICK_PORT)
    if (!path.trim() || sending) return
    if (!target) {
      setError('请选择附近设备，或输入有效的快传地址。')
      return
    }
    setSending(true)
    setNotice('')
    setError('')
    setProgress(undefined)
    try {
      const channel = new Channel<QuickProgress>(setProgress)
      await invoke('send_quick_file', { path: path.trim(), target, progress: channel })
      setNotice('对方已确认文件保存成功。')
    } catch (cause) {
      setProgress(undefined)
      setError(errorText(cause))
    } finally {
      setSending(false)
    }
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
            disabled={sending} spellCheck={false} autoComplete="off" onChange={event => setPath(event.target.value)} />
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
            actionHint="点击圆泡选择快传目标"
            getAction={device => {
              const target = `${device.ip}:${device.quick_port}`
              return {
                label: `选择 ${device.name.trim() || 'ClipShare'}`,
                selected: address === target,
                disabled: sending,
                onActivate: () => setAddress(target),
              }
            }} />
          <NearbyDeviceList count={devices.length}>
            {devices.map(device => {
              const target = device.ip + ':' + device.quick_port
              return <NearbyDeviceCard key={target} name={device.name.trim() || 'ClipShare'} address={target}
                selected={address === target} disabled={sending} onChoose={() => setAddress(target)} />
            })}
          </NearbyDeviceList>
          <label htmlFor="quick-address">快传地址</label>
          <Input id="quick-address" value={address} placeholder="例如 192.168.1.42:9528"
            disabled={sending} spellCheck={false} autoComplete="off" onChange={event => setAddress(event.target.value)} />
        </section>
      </div>

      <div className="quick-actions">
        {sending && <Button onClick={() => void invoke('cancel_quick_send').catch(cause => setError(errorText(cause)))}>取消发送</Button>}
        <Button type="primary" icon={<SendOutlined aria-hidden="true" />} loading={sending}
          disabled={!path.trim() || !address.trim()} onClick={() => void send()}>发送文件</Button>
      </div>
      {progress && <>
        <p className="hint" role="status">
          {progress.waiting ? '等待对方确认…' : `已发送 ${fileSize(progress.sent)} / ${fileSize(progress.total)}`}
        </p>
        {!progress.waiting && <Progress size="small" percent={progressPercent(progress.sent, progress.total)} />}
      </>}
      {notice && <p className="hint" role="status">{notice}</p>}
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
        {incoming && incoming.phase !== 'waiting' && <div className="quick-receipt" role="status">
          <strong className="quick-filename">{incoming.file.name}</strong>
          {incoming.phase === 'receiving' && <>
            <p className="hint">正在接收 · {fileSize(incoming.received)} / {fileSize(incoming.file.bytes)}</p>
            <Progress size="small" percent={progressPercent(incoming.received, incoming.file.bytes)} />
          </>}
          {incoming.phase === 'complete' && <p className="hint">已保存到接收目录</p>}
          {incoming.phase === 'declined' && <p className="hint">已拒绝接收</p>}
          {incoming.phase === 'failed' && <p className="action-error">{incoming.detail ?? '接收失败'}</p>}
        </div>}
      </section>
    </section>
  )
}
