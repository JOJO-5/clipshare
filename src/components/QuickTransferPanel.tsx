import { useCallback, useEffect, useRef, useState } from 'react'
import { Channel, invoke } from '@tauri-apps/api/core'
import { getCurrentWebview } from '@tauri-apps/api/webview'
import { Button, Input, Modal, Switch } from 'antd'
import {
  CheckOutlined, ClockCircleOutlined, CloseOutlined, FileAddOutlined, FolderOpenOutlined,
  InboxOutlined, SearchOutlined, SendOutlined,
} from '@ant-design/icons'
import { displayAddress, errorText, parseAddress } from '../connection'
import { useNearby } from '../nearby'
import { NearbyScanStatus, type RadarTransferPhase } from './NearbyScanStatus'
import { NearbyDeviceCard, NearbyDeviceList } from './NearbyDeviceCard'
import { RemoteDiscovery } from './RemoteDiscovery'
import { fileSize, progressPercent, QUICK_PORT, type QuickProgress, type useQuickTransfer } from '../quickTransfer'

type Transfer = ReturnType<typeof useQuickTransfer>
type OutgoingTransfer = { phase: 'starting' | RadarTransferPhase; progress?: QuickProgress }

function itemName(path: string) {
  return path.replace(/[\\/]+$/, '').split(/[\\/]/).pop() || path
}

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
  const batch = incoming?.file.batch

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
      okText={batch ? '接收整批' : '接收文件'}
      cancelText="拒绝"
      confirmLoading={deciding}
      onOk={() => void decide(true)}
      onCancel={() => void decide(false)}
      centered
    >
      {incoming && <>
        <p className="quick-filename">{incoming.file.name}</p>
        <p className="hint">来自 {incoming.peer} · {fileSize(incoming.file.bytes)}</p>
        {batch && <>
          <p className="hint">{batch.files} 个文件 · {batch.directories} 个文件夹</p>
          <ul className="quick-request-items">
            {(batch.root_count > 1 ? batch.roots : []).map(name => <li key={name}>{name}</li>)}
          </ul>
          {batch.root_count > batch.roots.length && <p className="hint">另有 {batch.root_count - batch.roots.length} 个项目</p>}
        </>}
      </>}
      {error && <p className="action-error" role="alert">{error}</p>}
    </Modal>
  )
}

export function QuickTransferPanel({ transfer, active }: { transfer: Transfer; active: boolean }) {
  const { state, refresh } = transfer
  const nearby = useNearby()
  const [paths, setPaths] = useState<string[]>([])
  const [manualPath, setManualPath] = useState('')
  const [picking, setPicking] = useState(false)
  const [address, setAddress] = useState('')
  const [dragging, setDragging] = useState(false)
  const [changing, setChanging] = useState(false)
  const [receiveAddresses, setReceiveAddresses] = useState<string[]>([])
  const [outgoing, setOutgoing] = useState<OutgoingTransfer>()
  const [error, setError] = useState('')
  const [explorerEnabled, setExplorerEnabled] = useState<boolean>()
  const [changingExplorer, setChangingExplorer] = useState(false)
  const [explorerError, setExplorerError] = useState('')
  const appliedDraft = useRef<number>()
  const { scan } = nearby
  const devices = nearby.devices.filter(device => device.quick_port)
  const target = parseAddress(address, QUICK_PORT)
  const selectedAddress = target && displayAddress(target)
  const selectedDevice = devices.find(device => `${device.ip}:${device.quick_port}` === selectedAddress)
  const selectedName = selectedDevice && (selectedDevice.name.trim() || 'ClipShare')
  const sending = outgoing !== undefined && outgoing.phase !== 'complete'
  const recentAddress = state.recent_target && displayAddress(state.recent_target)
  const typedPath = manualPath.trim().replace(/^"(.*)"$/, '$1')
  const selection = Array.from(new Set(typedPath ? [...paths, typedPath] : paths))

  const addPaths = useCallback((items: string[]) => {
    if (!items.length) return
    setPaths(current => Array.from(new Set([...current, ...items])))
    setOutgoing(undefined)
    setError('')
  }, [])

  useEffect(() => {
    if (!state.draft || sending || appliedDraft.current === state.draft.id) return
    appliedDraft.current = state.draft.id
    setPaths([state.draft.path])
    setManualPath('')
    if (recentAddress) setAddress(recentAddress)
    setOutgoing(undefined)
    setError('')
  }, [state.draft, sending, recentAddress])

  useEffect(() => {
    if (!active || !state.explorer) return
    let disposed = false
    void invoke<boolean>('get_explorer_quick_send').then(value => {
      if (!disposed) setExplorerEnabled(value)
    }).catch(cause => {
      if (!disposed) setExplorerError(errorText(cause))
    })
    return () => { disposed = true }
  }, [active, state.explorer])

  const changeExplorer = async (enabled: boolean) => {
    setChangingExplorer(true)
    setExplorerError('')
    try {
      setExplorerEnabled(await invoke<boolean>('set_explorer_quick_send', { enabled }))
    } catch (cause) {
      setExplorerError(errorText(cause))
    } finally {
      setChangingExplorer(false)
    }
  }

  const pick = async (folders: boolean) => {
    setPicking(true)
    try {
      addPaths(await invoke<string[]>('pick_quick_paths', { folders }))
    } catch (cause) {
      setError(errorText(cause))
    } finally {
      setPicking(false)
    }
  }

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
      if (payload.type === 'drop') addPaths(payload.paths)
    }).then(unlisten => {
      if (disposed) unlisten()
      else stop = unlisten
    }).catch(() => undefined)
    return () => {
      disposed = true
      stop?.()
    }
  }, [active, sending, addPaths])

  const send = async () => {
    if (!selection.length || sending || picking) return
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
      await invoke('send_quick_files', { paths: selection, target, progress: channel })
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
  const sendLabel = {
    starting: '正在准备快传',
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
          <p className="hint">文件和文件夹可以一起发送，接收方只需确认一次。</p>
        </div>
        <Button icon={<FolderOpenOutlined aria-hidden="true" />} onClick={openFolder}>接收目录</Button>
      </header>

      <div className="quick-grid">
        <section className="quick-card" aria-labelledby="quick-file-heading">
          <h3 id="quick-file-heading">发送文件</h3>
          <div className="quick-drop" data-dragging={dragging}>
            <InboxOutlined aria-hidden="true" />
            <span>{paths.length ? '继续拖入文件或文件夹' : '拖入文件或文件夹'}</span>
          </div>
          {state.explorer && <div className="quick-pickers">
            <Button size="small" icon={<FileAddOutlined aria-hidden="true" />} disabled={sending || picking}
              onClick={() => void pick(false)}>选择文件</Button>
            <Button size="small" icon={<FolderOpenOutlined aria-hidden="true" />} disabled={sending || picking}
              onClick={() => void pick(true)}>选择文件夹</Button>
          </div>}
          {paths.length > 0 && <>
            <div className="quick-heading">
              <span className="hint">已选 {paths.length} 项</span>
              <Button type="text" size="small" disabled={sending} onClick={() => {
                setPaths([])
                setManualPath('')
                setOutgoing(undefined)
                setError('')
              }}>清空</Button>
            </div>
            <ul className="quick-selection" aria-label="待发送项目">
              {paths.map(path => (
                <li key={path}>
                  <span title={path}>{itemName(path)}</span>
                  <Button type="text" size="small" icon={<CloseOutlined aria-hidden="true" />} disabled={sending}
                    aria-label={`移除 ${itemName(path)}`} onClick={() => {
                      setPaths(current => current.filter(item => item !== path))
                      setOutgoing(undefined)
                      setError('')
                    }} />
                </li>
              ))}
            </ul>
          </>}
          <label htmlFor="quick-path">手动添加路径</label>
          <Input id="quick-path" value={manualPath} placeholder="可粘贴完整文件或文件夹路径" onPressEnter={() => {
            if (!typedPath || sending) return
            addPaths([typedPath])
            setManualPath('')
          }}
            readOnly={sending} spellCheck={false} autoComplete="off" onChange={event => {
              setManualPath(event.target.value)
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
          {state.explorer && (
            <>
              <div className="quick-heading">
                <label htmlFor="quick-explorer">资源管理器右键发送</label>
                <Switch id="quick-explorer" checked={explorerEnabled ?? false}
                  disabled={explorerEnabled === undefined} loading={changingExplorer}
                  onChange={enabled => void changeExplorer(enabled)} />
              </div>
              {explorerEnabled && <p className="hint">右键一个文件或文件夹，选择「使用 ClipShare 快传」。</p>}
              {explorerError && <p className="action-error" role="alert">{explorerError}</p>}
            </>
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
          {recentAddress && selectedAddress !== recentAddress && (
            <Button size="small" disabled={sending} onClick={() => selectAddress(recentAddress)}>
              最近目标 · {recentAddress}
            </Button>
          )}
        </section>
      </div>

      <div className="quick-actions">
        {sending && <Button onClick={() => void invoke('cancel_quick_send').catch(cause => setError(errorText(cause)))}>取消发送</Button>}
        <Button type="primary" icon={<SendOutlined aria-hidden="true" />} loading={sending}
          disabled={!selection.length || !address.trim() || picking} onClick={() => void send()}>
          {selection.length > 1 ? `发送 ${selection.length} 项` : '发送文件'}
        </Button>
      </div>
      {error && <p className="action-error" role="alert">{error}</p>}

      <section className="quick-card quick-receiving" aria-labelledby="quick-receive-heading">
        <div className="quick-heading">
          <h3 id="quick-receive-heading">快传接收</h3>
          <Switch aria-label="开启快传接收" checked={state.receiving} loading={changing} onChange={enabled => void setReceiving(enabled)} />
        </div>
        <p className="hint">开关会在重启后恢复。收到文件时从系统托盘查看，每次接收都需确认。</p>
        {state.receiving && receiveAddresses.length > 0 && (
          <p className="hint">本机快传地址 {receiveAddresses.map(ip => `${ip}:${QUICK_PORT}`).join(' · ')}</p>
        )}
        {incoming && incoming.phase !== 'waiting' && <div className="quick-receipt">
          <strong className="quick-filename">{incoming.file.name}</strong>
          {incoming.file.batch && <p className="hint">
            {incoming.file.batch.files} 个文件 · {incoming.file.batch.directories} 个文件夹
          </p>}
          {incoming.phase === 'receiving' && <TransferFeedback
            receiving label="正在接收" phase="moving"
            detail={`${fileSize(incoming.received)} / ${fileSize(incoming.file.bytes)}`}
            percent={progressPercent(incoming.received, incoming.file.bytes)}
          />}
          {incoming.phase === 'complete' && <>
            <TransferFeedback label="接收成功" phase="complete" detail="文件已保存到接收目录" />
            <Button size="small" icon={<FolderOpenOutlined aria-hidden="true" />}
              onClick={() => void invoke('reveal_quick_file', { id: incoming.id }).catch(cause => setError(errorText(cause)))}>
              {incoming.file.batch ? '打开批次目录' : '在文件夹中显示'}
            </Button>
          </>}
          {incoming.phase === 'declined' && <p className="hint" role="status">已拒绝接收</p>}
          {incoming.phase === 'failed' && <p className="action-error" role="alert">{incoming.detail ?? '接收失败'}</p>}
        </div>}
      </section>
    </section>
  )
}
