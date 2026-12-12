import { FileGlyph, GlassFolder } from './TransferArt'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { Channel, invoke } from '@tauri-apps/api/core'
import { getCurrentWebview } from '@tauri-apps/api/webview'
import { Button, Input, Modal, Switch, message } from 'antd'
import {
  CheckOutlined, ClockCircleOutlined, CloseOutlined, FileAddOutlined, FolderOpenOutlined,
  InboxOutlined, SettingOutlined, StarFilled, DesktopOutlined, SearchOutlined, SendOutlined,
} from '@ant-design/icons'
import { displayAddress, errorText, parseAddress } from '../connection'
import { useNearby } from '../nearby'
import { NearbyScanStatus, type RadarTransferPhase } from './NearbyScanStatus'
import { NearbyDeviceCard, NearbyDeviceList } from './NearbyDeviceCard'
import { RemoteDiscovery } from './RemoteDiscovery'
import {
  fileSize, progressPercent, QUICK_PORT, type QuickFile, type QuickProgress, type QuickSendResult, type useQuickTransfer,
  type QuickPreferences,
} from '../quickTransfer'

type Transfer = ReturnType<typeof useQuickTransfer>
type OutgoingTransfer = {
  phase: 'starting' | 'reconnecting' | RadarTransferPhase
  progress?: QuickProgress
  files: Record<number, QuickFile>
  retryId?: number[]
  rate?: number
}

const filePhaseLabels: Record<QuickFile['phase'], string> = {
  pending: '待传输', verifying: '校验断点中', transferring: '传输中', complete: '已保存', failed: '未完成',
}

function remainingTime(seconds: number) {
  const rounded = Math.ceil(seconds)
  const minutes = Math.floor(rounded / 60)
  return minutes ? `${minutes} 分 ${rounded % 60} 秒` : `${rounded} 秒`
}

function FileDetails({ files, retryId, busy, onRetry }: {
  files: Record<number, QuickFile>
  retryId?: number[]
  busy: boolean
  onRetry: (id: number[], index: number) => void
}) {
  const [limit, setLimit] = useState(40)
  const items = Object.values(files)
  if (!items.length) return null
  const saved = items.filter(item => item.phase === 'complete').length
  const failed = items.filter(item => item.phase === 'failed')
  const ordered = retryId ? [...failed, ...items.filter(item => item.phase !== 'failed')] : items
  return (
    <details className="quick-file-details" open={retryId ? true : undefined}>
      <summary>文件明细 · 已保存 {saved}/{items.length}{failed.length ? ` · ${failed.length} 项未完成` : ''}</summary>
      <ul>
        {ordered.slice(0, limit).map(file => <li key={file.index}>
          <div className="quick-file-info">
            <strong className="quick-filename" title={file.name}>{file.name}</strong>
            <span className="hint">{file.detail || `${filePhaseLabels[file.phase]} · ${fileSize(file.total)}`}</span>
          </div>
          {retryId && file.phase === 'failed' && <Button size="small" disabled={busy}
            aria-label={`重试 ${file.name}`} onClick={() => onRetry(retryId, file.index)}>重试</Button>}
        </li>)}
      </ul>
      {ordered.length > limit && <Button size="small" type="text" onClick={() => setLimit(limit + 40)}>显示更多文件</Button>}
    </details>
  )
}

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

export function QuickTransferRequest({ incoming, open, onDismiss }: {
  incoming: Transfer['state']['incoming']
  open: boolean
  onDismiss: () => void
}) {
  const [error, setError] = useState('')
  const [deciding, setDeciding] = useState<'accept' | 'decline'>()
  const id = incoming?.id
  const batch = incoming?.file.batch

  useEffect(() => { setError('') }, [id])

  const decide = async (accept: boolean) => {
    if (!incoming || deciding) return
    setDeciding(accept ? 'accept' : 'decline')
    setError('')
    try {
      await invoke('decide_quick_transfer', { id: incoming.id, accept })
    } catch (cause) {
      setError(errorText(cause))
    } finally {
      setDeciding(undefined)
    }
  }

  return (
    <Modal
      open={open}
      title="收到快传请求"
      maskClosable={false}
      closable={!deciding}
      keyboard={!deciding}
      onCancel={onDismiss}
      footer={[
        <Button key="dismiss" disabled={Boolean(deciding)} onClick={onDismiss}>稍后处理</Button>,
        <Button key="decline" disabled={Boolean(deciding)} loading={deciding === 'decline'} onClick={() => void decide(false)}>拒绝</Button>,
        <Button key="accept" type="primary" disabled={Boolean(deciding)} loading={deciding === 'accept'}
          onClick={() => void decide(true)}>{batch ? '接收整批' : '接收文件'}</Button>,
      ]}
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
      <p className="hint">收起后，可在请求有效期内从快传页或托盘重新打开。</p>
      {error && <p className="action-error" role="alert">{error}</p>}
    </Modal>
  )
}

export function QuickTransferPanel({ transfer, active, onOpenRequest }: {
  transfer: Transfer
  active: boolean
  onOpenRequest: () => void
}) {
  const { state, refresh } = transfer
  const nearby = useNearby()
  const [paths, setPaths] = useState<string[]>([])
  const [manualPath, setManualPath] = useState('')
  const [picking, setPicking] = useState(false)
  const [address, setAddress] = useState('')
  const [chosenDevice, setChosenDevice] = useState<{ address: string; name: string }>()
  const [dragging, setDragging] = useState(false)
  const [changing, setChanging] = useState(false)
  const [receiveAddresses, setReceiveAddresses] = useState<string[]>([])
  const [outgoing, setOutgoing] = useState<OutgoingTransfer>()
  const [error, setError] = useState('')
  const [explorerEnabled, setExplorerEnabled] = useState<boolean>()
  const [changingExplorer, setChangingExplorer] = useState(false)
  const [explorerError, setExplorerError] = useState('')
  const [preferences, setPreferences] = useState<QuickPreferences>()
  const [savingPreference, setSavingPreference] = useState(false)
  const [favoriteName, setFavoriteName] = useState<string>()
  const [directoryInput, setDirectoryInput] = useState<string>()
  const [copiedPathId, setCopiedPathId] = useState<number>()
  const [trustSender, setTrustSender] = useState<{ receiptId: number; name: string }>()
  const [panel, setPanel] = useState<'receive' | 'address'>()
  const [draftAddress, setDraftAddress] = useState('')
  const draftTarget = parseAddress(draftAddress, QUICK_PORT)
  const draftFavorite = draftTarget && preferences?.favorites.find(item => displayAddress(item) === displayAddress(draftTarget))
  const [toast, toastContext] = message.useMessage()
  const receiptRef = useRef<HTMLElement>(null)
  const appliedDraft = useRef<number>()
  const { scan } = nearby
  const devices = nearby.devices.filter(device => device.quick_port)
  const target = useMemo(() => parseAddress(address, QUICK_PORT), [address])
  const selectedAddress = target && displayAddress(target)
  const selectedDevice = devices.find(device => `${device.ip}:${device.quick_port}` === selectedAddress)
  const selectedFavorite = preferences?.favorites.find(item => displayAddress(item) === selectedAddress)
  const selectedName = selectedFavorite?.name || selectedDevice?.name.trim()
    || (chosenDevice?.address === selectedAddress ? chosenDevice?.name : undefined)
  const sending = outgoing !== undefined && outgoing.phase !== 'complete' && outgoing.phase !== 'interrupted'
  const recentAddress = state.recent_target ? displayAddress(state.recent_target) : undefined
  const typedPath = manualPath.trim().replace(/^"(.*)"$/, '$1')
  const selection = useMemo(() => Array.from(new Set(typedPath ? [...paths, typedPath] : paths)), [paths, typedPath])

  const addPaths = useCallback((items: string[]) => {
    if (!items.length) return
    setPaths(current => Array.from(new Set([...current, ...items])))
    setOutgoing(undefined)
    setError('')
  }, [])

  useEffect(() => {
    let active = true
    void invoke<QuickPreferences>('get_quick_preferences').then(value => {
      if (active) setPreferences(value)
    }).catch(cause => { if (active) setError(errorText(cause)) })
    return () => { active = false }
  }, [])

  const savePreference = async (update: () => Promise<QuickPreferences | undefined>) => {
    setSavingPreference(true)
    setError('')
    try {
      const updated = await update()
      if (updated) {
        setPreferences(updated)
        if (updated.menu_error) setError(updated.menu_error)
      }
    } catch (cause) {
      setError(errorText(cause))
    } finally {
      setSavingPreference(false)
    }
  }

  const chooseDirectory = () => {
    if (!state.explorer) {
      setDirectoryInput(preferences?.directory ?? '')
      return
    }
    void savePreference(async () => {
      const path = await invoke<string | null>('pick_quick_receive_directory')
      if (path) return invoke<QuickPreferences>('set_quick_receive_directory', { path })
    })
  }

  const saveFavorite = (item: NonNullable<typeof target>, name: string | null) =>
    savePreference(async () => {
      const result = await invoke<QuickPreferences>('set_quick_favorite', { target: item, name })
      setFavoriteName(undefined)
      if (name === null) {
        const removed = preferences?.favorites.find(device => displayAddress(device) === displayAddress(item))
        if (removed) {
          const key = displayAddress(item)
          void toast.open({ key, duration: 6, content: <>已移除 {removed.name}
            <Button type="link" size="small" onClick={() => {
              toast.destroy(key)
              void saveFavorite(removed, removed.name)
            }}>撤销</Button></> })
        }
      }
      return result
    })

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

  const send = useCallback(async (retry?: { id: number[]; index?: number }, explorerId?: number) => {
    if (sending || picking || (!retry && explorerId === undefined && !selection.length)) return
    if (!retry && explorerId === undefined && !target) {
      setError('请选择附近设备，或输入有效的快传地址。')
      return
    }
    setOutgoing(previous => ({
      phase: 'starting',
      files: retry ? previous?.files ?? {} : {},
    }))
    setError('')
    let listening = true
    let sample: { time: number; index: number; bytes: number } | undefined
    let rate: number | undefined
    try {
      const channel = new Channel<QuickProgress>(progress => {
        if (!listening) return
        const phase = progress.reconnecting ? 'reconnecting' : progress.waiting ? 'waiting'
          : progress.sent === progress.total && progress.file?.phase !== 'failed' ? 'saving' : 'transferring'
        const file = progress.file
        if (file?.phase === 'transferring') {
          const time = performance.now()
          if (!sample || sample.index !== file.index || file.done < sample.bytes) {
            sample = { time, index: file.index, bytes: file.done }
            rate = undefined
          } else if (time - sample.time >= 200 && file.done > sample.bytes) {
            const instant = (file.done - sample.bytes) * 1000 / (time - sample.time)
            rate = rate === undefined ? instant : rate * .7 + instant * .3
            sample = { time, index: file.index, bytes: file.done }
          }
        } else if (progress.waiting || progress.reconnecting) {
          sample = undefined
          rate = undefined
        }
        const speed = rate
        setOutgoing(previous => {
          const files = progress.files ? { ...previous?.files, ...Object.fromEntries(progress.files.map(item => [item.index, item])) }
            : previous?.files ?? {}
          return { phase, progress, rate: speed, files }
        })
      })
      const result = retry
        ? await invoke<QuickSendResult>('retry_quick_send', { id: retry.id, file: retry.index ?? null, progress: channel })
        : explorerId === undefined
          ? await invoke<QuickSendResult>('send_quick_files', { paths: selection, target, progress: channel })
          : await invoke<QuickSendResult>('send_explorer_quick_file', { id: explorerId, progress: channel })
      setOutgoing(previous => ({
        files: result.files ? Object.fromEntries(result.files.map(file => [file.index, file])) : previous?.files ?? {},
        progress: previous?.progress,
        phase: result.complete ? 'complete' : 'interrupted',
        retryId: result.retry_id ?? undefined,
      }))
      if (result.detail) setError(result.detail)
    } catch (cause) {
      setOutgoing(previous => retry && previous ? { ...previous, phase: 'interrupted', retryId: retry.id } : undefined)
      setError(errorText(cause))
    } finally {
      listening = false
    }
  }, [sending, picking, selection, target])

  useEffect(() => {
    const draft = state.draft
    if (!active || !draft || sending || picking || appliedDraft.current === draft.id) return
    appliedDraft.current = draft.id
    setPaths([draft.path])
    setManualPath('')
    const address = draft.destination ? displayAddress(draft.destination) : draft.error ? '' : recentAddress
    if (address !== undefined) setAddress(address)
    if (draft.destination) {
      void send(undefined, draft.id)
    } else {
      setOutgoing(undefined)
      setError(draft.error ?? '')
    }
  }, [active, state.draft, sending, picking, recentAddress, send])

  const selectAddress = (value: string, name?: string) => {
    if (name) setChosenDevice({ address: value, name })
    if (value === address) return
    if (!name) setChosenDevice(undefined)
    setAddress(value)
    setFavoriteName(undefined)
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
  const receiptAction = async (command: string, id: number) => {
    setError('')
    try {
      await invoke(command, { id })
      if (command === 'copy_quick_path') setCopiedPathId(id)
    } catch (cause) {
      setError(errorText(cause))
    }
  }
  const incoming = state.incoming
  const verifiedSender = incoming?.verified_sender?.join(',')
  const autoSenders = preferences?.auto_senders ?? []
  const alreadyTrusted = autoSenders.some(device => device.key_id.join(',') === verifiedSender)
  const receiptId = incoming?.id
  const receiptUnread = incoming?.unread
  useEffect(() => {
    const receipt = receiptRef.current
    if (!active || !receipt || !receiptUnread || receiptId === undefined) return

    let inView = false
    const markSeen = () => {
      if (inView && document.visibilityState === 'visible' && document.hasFocus()) {
        void invoke('mark_quick_receipt_seen', { id: receiptId }).catch(() => undefined)
      }
    }
    const observer = new IntersectionObserver(([entry]) => {
      inView = entry.isIntersecting
      markSeen()
    })
    observer.observe(receipt)
    window.addEventListener('focus', markSeen)
    document.addEventListener('visibilitychange', markSeen)
    return () => {
      observer.disconnect()
      window.removeEventListener('focus', markSeen)
      document.removeEventListener('visibilitychange', markSeen)
    }
  }, [active, receiptId, receiptUnread])
  const sendLabel = {
    starting: '正在准备快传',
    waiting: '等待对方确认',
    transferring: '正在发送',
    saving: '等待对方保存',
    complete: '发送成功',
    reconnecting: '连接中断 · 正在尝试续传',
    interrupted: '有文件待继续传输',
  }
  const progressDetail = outgoing?.progress && !outgoing.progress.waiting
    ? [
      (outgoing.progress.file?.phase === 'transferring' || outgoing.progress.file?.phase === 'verifying')
        && outgoing.progress.file.name,
      `${fileSize(outgoing.progress.sent)} / ${fileSize(outgoing.progress.total)}`,
      outgoing.rate && outgoing.phase === 'transferring'
        && `${fileSize(outgoing.rate)}/s · 约剩 ${remainingTime((outgoing.progress.total - outgoing.progress.sent) / outgoing.rate)}`,
    ].filter(Boolean).join(' · ')
    : selectedName || selectedAddress || undefined

  return (
    <section className="quick-panel" aria-label="文件快传">
      <Modal centered open={Boolean(trustSender)} title="自动接收此设备的快传" okText="开启自动接收" cancelText="取消"
        confirmLoading={savingPreference} okButtonProps={{ disabled: !trustSender?.name.trim() }}
        onCancel={() => { if (!savingPreference) setTrustSender(undefined) }} onOk={() => {
          if (!trustSender) return
          void savePreference(async () => {
            const updated = await invoke<QuickPreferences>('trust_quick_sender', trustSender)
            setTrustSender(undefined)
            return updated
          })
        }}>
        <p className="hint">该已配对设备发来的快传将直接保存到接收目录。你可以在「接收设置」随时关闭。</p>
        <Input aria-label="自动接收设备名称" maxLength={48} value={trustSender?.name} disabled={savingPreference}
          onChange={event => setTrustSender(current => current && { ...current, name: event.target.value })} />
        {error && <p className="action-error" role="alert">{error}</p>}
      </Modal>
      <header className="quick-heading quick-toolbar">
        <div>
          <h2>文件快传</h2>
        </div>
        <div className="quick-toolbar-actions">
          {incoming?.phase === 'waiting' && <Button size="small" type="primary" onClick={onOpenRequest}>待确认请求</Button>}
          <Button size="small" icon={<FolderOpenOutlined aria-hidden="true" />} onClick={openFolder}>接收目录</Button>
          <Button size="small" icon={<SettingOutlined />} aria-label="接收设置" title="接收设置" onClick={() => setPanel('receive')} />
          <div className="quick-receive-toggle" data-enabled={state.receiving}>
            <label htmlFor="quick-receive-toggle">{state.receiving ? '接收已开启' : '接收已关闭'}</label>
            <Switch id="quick-receive-toggle" size="small" aria-label="快传接收" checked={state.receiving}
              loading={changing} onChange={enabled => void setReceiving(enabled)} />
          </div>
        </div>
      </header>

      {toastContext}
      <Modal open={!!panel} destroyOnHidden title={panel === 'receive' ? '接收设置' : '设备与地址'}
        onCancel={() => setPanel(undefined)} footer={null} centered>
        {panel === 'receive' ?
      <section className="quick-card quick-receiving" aria-label="接收选项">
        <p className="hint">接收状态会在重启后恢复。可在右下角提醒或托盘处理新请求。</p>
        <div className="quick-receipt">
          <strong>自动接收设备</strong>
          {!autoSenders.length && <p className="hint">先在设备连接页完成配对。手动收完一次快传后，可在接收结果中开启自动接收。</p>}
          {autoSenders.map(device => <div className="quick-preference-actions" key={device.key_id.join(',')}>
            <span>{device.name}</span>
            <Button size="small" disabled={savingPreference} aria-label={`关闭 ${device.name} 的自动接收`}
              onClick={() => void savePreference(() => invoke<QuickPreferences>('remove_quick_auto_sender', { keyId: device.key_id }))}>
              关闭自动接收
            </Button>
          </div>)}
        </div>
        {preferences && <div className="quick-receipt">
          <strong>接收目录</strong>
          <p className="hint quick-filename">{preferences.directory}</p>
          <div className="quick-preference-actions">
            <Button size="small" disabled={savingPreference} onClick={chooseDirectory}>更改接收目录</Button>
            {preferences.custom_directory && <Button size="small" disabled={savingPreference} onClick={() =>
              void savePreference(() => invoke<QuickPreferences>('set_quick_receive_directory', { path: null }))}>恢复默认</Button>}
          </div>
          {directoryInput !== undefined && <div className="quick-preference-actions">
            <Input aria-label="新的接收目录" value={directoryInput} disabled={savingPreference}
              onChange={event => setDirectoryInput(event.target.value)} />
            <Button size="small" disabled={!directoryInput.trim() || savingPreference} onClick={() => void savePreference(async () => {
              const updated = await invoke<QuickPreferences>('set_quick_receive_directory', { path: directoryInput.trim() })
              setDirectoryInput(undefined)
              return updated
            })}>保存目录</Button>
            <Button size="small" disabled={savingPreference} onClick={() => setDirectoryInput(undefined)}>取消</Button>
          </div>}
        </div>}
        {state.receiving && receiveAddresses.length > 0 && (
          <p className="hint">本机快传地址 {receiveAddresses.map(ip => `${ip}:${QUICK_PORT}`).join(' · ')}</p>
        )}
      </section>
        : <div className="quick-card quick-address-options">
          <NearbyDeviceList count={devices.length}>
            {devices.map(device => {
              const target = device.ip + ':' + device.quick_port
              return <NearbyDeviceCard key={target} name={device.name.trim() || 'ClipShare'} address={target}
                selected={selectedAddress === target} disabled={sending} onChoose={() => { selectAddress(target, device.name.trim() || 'ClipShare'); setPanel(undefined) }} />
            })}
          </NearbyDeviceList>
          <label htmlFor="quick-address">快传地址</label>
          <Input id="quick-address" value={draftAddress} placeholder="例如 192.168.1.42:9528"
            readOnly={sending} spellCheck={false} autoComplete="off" onChange={event => { setDraftAddress(event.target.value); setFavoriteName(undefined) }} />
          <RemoteDiscovery nearby={nearby} disabled={sending} />
          {preferences && draftTarget && favoriteName === undefined && <Button size="small" disabled={sending || savingPreference}
            onClick={() => setFavoriteName(draftFavorite?.name || (displayAddress(draftTarget) === selectedAddress && selectedName) || displayAddress(draftTarget))}>
            {draftFavorite ? '修改常用设备名称' : '设为常用设备'}
          </Button>}
          {draftTarget && favoriteName !== undefined && <div className="quick-preference-actions">
            <Input aria-label="常用设备名称" value={favoriteName} maxLength={48}
              onChange={event => setFavoriteName(event.target.value)} disabled={savingPreference} />
            <Button size="small" disabled={!favoriteName.trim() || sending || savingPreference}
              onClick={() => void saveFavorite(draftTarget, favoriteName)}>保存设备</Button>
            <Button size="small" disabled={savingPreference} onClick={() => setFavoriteName(undefined)}>取消</Button>
          </div>}

          <Button type="primary" disabled={!draftTarget || sending} onClick={() => { selectAddress(draftAddress); setPanel(undefined) }}>使用此地址</Button>
        </div>}
        {error && <p className="action-error" role="alert">{error}</p>}
      </Modal>
      <div className="quick-scroll" data-received={incoming?.phase === 'complete'}>
      {(!!preferences?.favorites.length || (recentAddress && selectedAddress !== recentAddress)) && <div className="quick-favorites">
        {!!preferences?.favorites.length && <>
            <strong><StarFilled /> 常用设备</strong>
            {preferences.favorites.map(device => <div className="quick-preference-actions" key={displayAddress(device)}>
              <Button size="small" icon={<DesktopOutlined />} title={displayAddress(device)} aria-pressed={displayAddress(device) === selectedAddress}
                disabled={sending} onClick={() => selectAddress(displayAddress(device), device.name)}>
                {device.name}
              </Button>
              <Button size="small" type="text" aria-label={`移除常用设备 ${device.name}`}
                disabled={savingPreference} onClick={() => void saveFavorite(device, null)} title="移除常用设备"><CloseOutlined /></Button>
            </div>)}
        </>}
          {recentAddress && selectedAddress !== recentAddress && (
            <Button size="small" disabled={sending} onClick={() => selectAddress(recentAddress)}>
              最近目标 · {recentAddress}
            </Button>
          )}
      </div>}

      {incoming && incoming.phase !== 'waiting' && <section className="quick-card quick-receipt" data-complete={incoming.phase === 'complete'} ref={receiptRef} aria-label="最近快传接收结果">
        {incoming.phase === 'complete' ? <div className="receipt-summary">
          <FileGlyph name={incoming.file.name} folder={!!incoming.file.batch} />
          <div className="receipt-copy">
            <strong className="quick-filename" title={incoming.file.name}>{incoming.file.name}</strong>
            <span className="hint" role="status"><CheckOutlined /> {incoming.auto_received ? '已自动接收' : '接收成功'} · {incoming.peer} · {fileSize(incoming.file.bytes)}
              {incoming.file.batch && ' · ' + incoming.completed_files + ' 个文件'}</span>
          </div>
          {incoming.can_reveal && <Button type="primary" size="small" onClick={() =>
            void receiptAction(incoming.file.batch ? 'reveal_quick_file' : 'open_quick_file', incoming.id)}>
            {incoming.file.batch ? '打开批次目录' : '打开文件'}</Button>}
        </div> : <>
        <strong className="quick-filename">{incoming.file.name}</strong>
        {incoming.auto_received && <p className="hint">由 {incoming.peer} 发来 · 自动接收</p>}
        {incoming.file.batch && <p className="hint">
          {incoming.file.batch.files} 个文件 · {incoming.file.batch.directories} 个文件夹
        </p>}
        {incoming.phase === 'receiving' && <TransferFeedback
          receiving label={incoming.file_progress?.phase === 'verifying' ? '正在校验续传位置' : '正在接收'} phase="moving"
          detail={`${fileSize(incoming.received)} / ${fileSize(incoming.file.bytes)}`}
          percent={progressPercent(incoming.received, incoming.file.bytes)}
        />}
        {(incoming.completed_files > 0 || incoming.failed_files > 0) && <p className="hint">
          已保存 {incoming.completed_files} 个文件{incoming.failed_files > 0 ? ` · ${incoming.failed_files} 个待重试` : ''}
        </p>}
        {incoming.phase === 'receiving' && incoming.file_progress?.phase === 'transferring' && <p className="hint quick-current-file">
          当前文件 {incoming.file_progress.name} · {fileSize(incoming.file_progress.done)} / {fileSize(incoming.file_progress.total)}
        </p>}
        {incoming.phase === 'interrupted' && <p className="hint" role="status">{incoming.detail || '等待发送方继续传输'}</p>}
        </>}
        {incoming.can_reveal && incoming.phase !== 'receiving' &&
          <details key={incoming.id} className="quick-secondary receipt-more" open={incoming.phase !== 'complete'}>
            <summary>{verifiedSender && !alreadyTrusted && incoming.phase === 'complete' ? '更多操作 · 可开启自动接收' : '更多操作'}</summary>
            <div className="quick-preference-actions">
            {incoming.phase !== 'complete' && !incoming.file.batch && <Button size="small" onClick={() => void receiptAction('open_quick_file', incoming.id)}>打开文件</Button>}
            {(!incoming.file.batch || incoming.phase !== 'complete') && <Button size="small" icon={<FolderOpenOutlined aria-hidden="true" />}
              onClick={() => void receiptAction('reveal_quick_file', incoming.id)}>
              {incoming.file.batch ? '打开批次目录' : '在文件夹中显示'}
            </Button>}
            <Button size="small" onClick={() => void receiptAction('copy_quick_path', incoming.id)}>复制路径</Button>
            {incoming.phase === 'complete' && verifiedSender && !alreadyTrusted &&
              <Button size="small" disabled={savingPreference} onClick={() => {
                setError('')
                setTrustSender({ receiptId: incoming.id, name: incoming.peer })
              }}>
                以后自动接收此设备
              </Button>}
            {copiedPathId === incoming.id && <span className="hint" role="status">已复制路径</span>}
            </div>
          </details>
        }
        {incoming.phase === 'declined' && <p className="hint" role="status">已拒绝接收</p>}
        {incoming.phase === 'failed' && <p className="action-error" role="alert">{incoming.detail ?? '接收失败'}</p>}
      </section>}

      <div className="quick-grid">
        <section className="quick-card" data-active={!!outgoing} aria-labelledby="quick-file-heading">
          <h3 id="quick-file-heading">发送文件</h3>
          <div className="quick-drop" data-dragging={dragging} data-compact={!!selection.length || !!outgoing}>
            <GlassFolder />
            <span>{dragging ? '松开即可添加' : paths.length ? '继续拖入文件或文件夹' : '拖入文件或文件夹'}</span>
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
                  <span title={path}><FileGlyph name={itemName(path)} /> {itemName(path)}</span>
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
          <details className="quick-secondary">
            <summary>手动路径与发送选项{typedPath && <span> · 已填写路径</span>}</summary>
            <div className="quick-secondary-content">
              <label htmlFor="quick-path">手动添加路径</label>
              <Input id="quick-path" value={manualPath} placeholder="粘贴完整文件或文件夹路径…" onPressEnter={() => {
                if (!typedPath || sending) return
                addPaths([typedPath])
                setManualPath('')
              }}
                readOnly={sending} spellCheck={false} autoComplete="off" onChange={event => {
                  setManualPath(event.target.value)
                  setOutgoing(undefined)
                  setError('')
                }} />
              {state.explorer && <>
                <div className="quick-heading">
                  <label htmlFor="quick-explorer">资源管理器右键发送</label>
                  <Switch id="quick-explorer" checked={explorerEnabled ?? false}
                    disabled={explorerEnabled === undefined} loading={changingExplorer}
                    onChange={enabled => void changeExplorer(enabled)} />
                </div>
                {explorerEnabled && <p className="hint">右键文件或文件夹，可选「使用 ClipShare 快传」或「ClipShare 发送到常用设备」。</p>}
                {explorerError && <p className="action-error" role="alert">{explorerError}</p>}
              </>}
            </div>
          </details>
          {outgoing && (
            <>
              <TransferFeedback
                label={outgoing.phase === 'transferring' && outgoing.progress?.file?.phase === 'verifying'
                  ? '正在校验续传位置' : sendLabel[outgoing.phase]}
                phase={outgoing.phase === 'complete' ? 'complete' : outgoing.phase === 'transferring' ? 'moving' : 'pending'}
                detail={outgoing.phase === 'complete' ? `${selectedName || selectedAddress} 已保存文件` : progressDetail}
                percent={outgoing.phase === 'complete' ? 100 : outgoing.progress && !outgoing.progress.waiting
                  ? progressPercent(outgoing.progress.sent, outgoing.progress.total) : undefined}
              />
              <FileDetails files={outgoing.files} retryId={outgoing.retryId} busy={sending}
                onRetry={(id, index) => void send({ id, index })} />
            </>
          )}
        </section>

        <section className="quick-card" aria-labelledby="quick-dest-heading">
          <div className="quick-heading">
            <h3 id="quick-dest-heading" tabIndex={-1}>目标设备</h3>
            <div className="quick-preference-actions">
            <Button size="small" onClick={() => {
              setDraftAddress(address)
              setFavoriteName(undefined)
              setPanel('address')
            }}>{devices.length > 6 ? '全部设备与地址' : '设备与地址'}</Button>
            <Button size="small" icon={<SearchOutlined aria-hidden="true" />}
              disabled={sending || nearby.scanning} onClick={() => void scan()}>刷新附近</Button></div>
          </div>
          <NearbyScanStatus percent={outgoing?.progress && progressPercent(outgoing.progress.sent, outgoing.progress.total)}
            scanning={nearby.scanning} error={nearby.error} devices={devices}
            empty={!devices.length ? '让对方开启快传接收，或手动输入地址。' : ''}
            actionHint={selectedAddress ? `已选中 ${selectedName || selectedAddress}` : '点击圆泡选择快传目标'}
            keepSelectedVisible
            transferPhase={outgoing?.phase === 'reconnecting' ? 'waiting'
              : outgoing?.phase === 'starting' ? 'waiting' : outgoing?.phase}
            getAction={device => {
              const target = `${device.ip}:${device.quick_port}`
              return {
                label: `选择 ${device.name.trim() || 'ClipShare'}`,
                selected: selectedAddress === target,
                disabled: sending,
                onActivate: () => selectAddress(target, device.name.trim() || 'ClipShare'),
              }
            }} />
        </section>
      </div>


      </div>

      <footer className="quick-dock">
        {error && !trustSender && <p className="action-error" role="alert">{error}</p>}
        <div className="quick-dock-row">
          <div className="quick-dock-summary" role="status">
            <strong>{outgoing ? sendLabel[outgoing.phase] : selection.length ? `已选 ${selection.length} 项` : '等待选择文件'}</strong>
            <span title={selectedName || selectedAddress || undefined}>{selectedAddress ? `发往 ${selectedName || selectedAddress}` : address.trim() ? '请检查快传地址' : '请选择目标设备'}</span>
          </div>
          <div className="quick-actions">
            {!sending && <Button className="quick-jump" size="small" onClick={() => {
              const heading = document.getElementById('quick-dest-heading')
              const radar = heading?.closest('section')?.querySelector('.nearby-radar-visual')
              heading?.focus({ preventScroll: true })
              const destination = radar ?? heading
              destination?.scrollIntoView({ block: 'center' })
            }}>选择设备</Button>}
            {sending && <Button onClick={() => void invoke('cancel_quick_send').catch(cause => setError(errorText(cause)))}>取消发送</Button>}
            {outgoing?.retryId && <Button disabled={sending} onClick={() => {
              if (outgoing.retryId) void send({ id: outgoing.retryId })
            }}>继续传输</Button>}
            <Button type="primary" icon={<SendOutlined aria-hidden="true" />} loading={sending}
              disabled={!selection.length || !target || picking} onClick={() => void send()}>
              {selection.length > 1 ? `发送 ${selection.length} 项` : '发送文件'}
            </Button>
          </div>
        </div>
      </footer>
    </section>
  )
}
