import { useEffect, useRef, useState } from 'react'
import { Button, Checkbox, Input, Modal, Select, type InputRef } from 'antd'
import { CloseOutlined, EditOutlined, PauseOutlined, PlayCircleOutlined, SearchOutlined, SendOutlined } from '@ant-design/icons'
import { Channel, invoke } from '@tauri-apps/api/core'
import { displayAddress as addressOf, errorText, parseAddress, type DeviceGroup, type SendTarget } from '../connection'
import type { PushController } from '../push'
import { useNearby, type NearbyDevice } from '../nearby'
import { NearbyScanStatus } from './NearbyScanStatus'
import { NearbyDeviceCard, NearbyDeviceList } from './NearbyDeviceCard'
import { RemoteDiscovery } from './RemoteDiscovery'

interface Props {
  initialTargets?: SendTarget[]
  groups?: DeviceGroup[]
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

const pushStatus = {
  connecting: '连接中',
  connected: '已连接',
  reconnecting: '重连中',
}

export function ManualSendPanel({ initialTargets, groups = [], push, ready, connectionAvailable, busy, onBusyChange, onActivate }: Props) {
  const [targets, setTargets] = useState(initialTargets ?? [])
  useEffect(() => setTargets(initialTargets ?? []), [initialTargets])
  const [groupName, setGroupName] = useState('')
  const [groupsOpen, setGroupsOpen] = useState(false)
  const [draft, setDraft] = useState('')
  const [name, setName] = useState('')
  const [editing, setEditing] = useState<string>()
  const [paused, setPaused] = useState(false)
  const [error, setError] = useState('')
  const [report, setReport] = useState<Pick<SendReport, 'batch_id' | 'label'>>()
  const [deliveries, setDeliveries] = useState<Record<string, Delivery>>({})
  const [pending, setPending] = useState<string[]>([])
  const [removed, setRemoved] = useState<{ target: SendTarget; index: number }>()
  const [notice, setNotice] = useState('')
  const [modal, modalContext] = Modal.useModal()
  const [nearbyOpen, setNearbyOpen] = useState(false)
  const [pairingDevice, setPairingDevice] = useState<SendTarget>()
  const [pairingCode, setPairingCode] = useState('')
  const [pairingError, setPairingError] = useState('')
  const [pairingNotice, setPairingNotice] = useState('')
  const pairingInput = useRef<InputRef>(null)
  const pairingHeading = useRef<HTMLElement>(null)
  const pairingTrigger = useRef<HTMLElement>()
  const nearby = useNearby()
  const nearbyReceivers = nearby.devices.filter(device => device.clipboard_port)
  const pairingAddress = pairingDevice ? addressOf(pairingDevice) : undefined
  const pairingIsSaved = targets.some(target => target.paired && addressOf(target) === pairingAddress)
  const validPairingCode = pairingCode.replace(/[- ]/g, '').length === 12

  useEffect(() => {
    if (!pairingAddress) return
    if (pairingIsSaved) pairingHeading.current?.focus()
    else pairingInput.current?.focus()
  }, [pairingAddress, pairingIsSaved])

  const active = push.state.active
  const peerByAddress = new Map(push.state.peers.map(peer => [addressOf(peer.target), peer]))
  const selectedAddresses = push.state.selected_targets.map(addressOf)
  const online = push.state.peers.filter(peer => peer.phase === 'connected').length

  const openNearbyDevice = (device: NearbyDevice, trigger: HTMLElement) => {
    if (!device.clipboard_port || busy) return
    const target = { ip: device.ip, port: device.clipboard_port, name: device.name.trim() || 'ClipShare' }
    pairingTrigger.current = trigger
    if (addressOf(target) === pairingAddress) {
      if (pairingIsSaved) pairingHeading.current?.focus()
      else pairingInput.current?.focus()
      return
    }
    setPairingNotice('')
    setPairingError('')
    setPairingCode('')
    setPairingDevice(target)
  }

  const closePairing = (restoreFocus: boolean) => {
    setPairingDevice(undefined)
    setPairingCode('')
    setPairingError('')
    if (restoreFocus) {
      const trigger = pairingTrigger.current
      requestAnimationFrame(() => trigger?.focus())
    }
    pairingTrigger.current = undefined
  }

  const pair = async () => {
    if (!pairingDevice || busy || pairingIsSaved || !validPairingCode) return
    setPairingError('')
    onBusyChange(true)
    try {
      const saved = await invoke<SendTarget[]>('pair_nearby_receiver', {
        target: pairingDevice,
        name: pairingDevice.name ?? '',
        code: pairingCode,
      })
      setTargets(saved)
      setPairingNotice(`已配对 ${pairingDevice.name}`)
      closePairing(true)
      setNotice('已配对，可在搜索范围内自动找回设备地址')
    } catch (cause) {
      setPairingError(errorText(cause))
    } finally {
      onBusyChange(false)
    }
  }

  const saveGroup = async (label: string, remove = false) => {
    setError('')
    onBusyChange(true)
    try {
      await invoke('change_device_group', {
        name: label,
        targets: remove ? null : targets.filter(target => selectedAddresses.includes(addressOf(target))),
      })
      if (!remove) setGroupsOpen(false)
      setGroupName('')
      setNotice(remove ? `已删除分组「${label}」` : `已保存分组「${label}」`)
    } catch (cause) {
      setError(errorText(cause))
    } finally {
      onBusyChange(false)
    }
  }

  const toggleTemporaryPause = async () => {
    setError('')
    try {
      await invoke('set_temporary_push_pause', { pause: !push.state.paused })
    } catch (cause) {
      setError(errorText(cause))
    }
  }

  const save = async (next: SendTarget[]) => {
    setError('')
    onBusyChange(true)
    try {
      const saved = await invoke<SendTarget[]>('save_send_targets', { targets: next })
      setTargets(saved)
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
    if (await save(next)) {
      clearDraft()
      if (removed && addressOf(removed.target) === addressOf(saved)) {
        setRemoved(undefined)
        setNotice('')
      }
    }
  }

  const clearDraft = () => {
    setDraft('')
    setName('')
    setEditing(undefined)
  }

  const removeTarget = async (target: SendTarget) => {
    const address = addressOf(target)
    const disconnects = peerByAddress.has(address)
    const confirmed = await modal.confirm({
      title: '移除「' + (target.name || address) + '」？',
      content: target.paired ? '将解除配对并移除设备。再次添加时可以重新配对。'
        : disconnects ? '将断开这台设备，并从已保存的接收设备中移除。' : '将从已保存的接收设备中移除。',
      okText: disconnects ? '移除并断开' : '移除设备',
      okButtonProps: { danger: true },
      cancelText: '取消',
      autoFocusButton: 'cancel',
    })
    if (!confirmed) return

    if (await save(targets.filter(item => item !== target))) {
      if (editing === address) clearDraft()
      setRemoved(target.paired ? undefined : { target, index: targets.indexOf(target) })
      setNotice('已移除 ' + (target.name || address))
    }
  }

  const undoRemoval = async () => {
    if (!removed || busy) return
    const next = [...targets]
    next.splice(removed.index, 0, removed.target)
    if (await save(next)) {
      setRemoved(undefined)
      setNotice('设备已恢复，可重新勾选')
    }
  }

  const changePush = async (command: 'start_push' | 'set_push_targets' | 'pause_push', addresses?: string[]) => {
    setError('')
    onBusyChange(true)
    try {
      await push.change(command, addresses && targets.filter(target => addresses.includes(addressOf(target))))
      if (command === 'pause_push') setPaused(true)
    } catch (cause) {
      setError(errorText(cause))
    } finally {
      onBusyChange(false)
    }
  }

  const chooseTarget = (address: string, checked: boolean) => {
    const next = checked ? [...selectedAddresses, address] : selectedAddresses.filter(key => key !== address)
    void changePush('set_push_targets', next)
  }

  const send = async (retry?: SendTarget) => {
    const destinations = retry ? [retry] : targets.filter(target => selectedAddresses.includes(addressOf(target)))
    if (busy || active || !ready || destinations.length === 0 || (retry && !report)) return

    setError('')
    if (!retry) {
      setReport(undefined)
      setDeliveries({})
    }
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
      {modalContext}
      <Modal className="nearby-dialog" open={nearbyOpen} title="附近接收设备" onCancel={() => {
        if (busy) return
        setNearbyOpen(false)
        closePairing(false)
        setPairingNotice('')
      }} footer={null}>
        <div className="nearby-toolbar">
          <RemoteDiscovery nearby={nearby} disabled={busy} />
          <Button size="small" disabled={nearby.scanning || busy} onClick={() => {
            setPairingNotice('')
            void nearby.scan()
          }}>重新搜索</Button>
        </div>
        <NearbyScanStatus scanning={nearby.scanning} error={nearby.error} devices={nearbyReceivers}
          empty={!nearbyReceivers.length ? '没有找到接收设备，可以手动输入地址。' : ''}
          actionHint="点击圆泡查看或配对"
          getAction={device => {
            const address = `${device.ip}:${device.clipboard_port}`
            const paired = targets.some(target => target.paired && addressOf(target) === address)
            const label = device.name.trim() || 'ClipShare'
            return {
              label: paired ? `查看 ${label}，已配对` : `配对 ${label}`,
              selected: pairingAddress === address,
              paired,
              disabled: busy,
              onActivate: button => openNearbyDevice(device, button),
            }
          }} />
        {pairingDevice && (
          <section className="nearby-pairing" aria-label={pairingIsSaved ? '已配对设备' : '设备配对'}>
            <div className="nearby-pairing-heading">
              <strong ref={pairingHeading} tabIndex={-1}>
                {pairingIsSaved ? `${pairingDevice.name} · 已配对` : `配对 ${pairingDevice.name}`}
              </strong>
              <Button size="small" type="text" disabled={busy} onClick={() => closePairing(true)}>
                {pairingIsSaved ? '收起' : '取消'}
              </Button>
            </div>
            {pairingIsSaved ? <p className="hint nearby-pairing-address">{pairingAddress}</p> : (
              <>
                <p className="hint">在接收设备的「多设备接收」页生成配对码。</p>
                <div className="send-group-form">
                  <Input ref={pairingInput} aria-label="配对码" placeholder="XXXX-XXXX-XXXX" maxLength={14} value={pairingCode}
                    autoComplete="off" spellCheck={false} disabled={busy}
                    onChange={event => setPairingCode(event.target.value.toUpperCase())} onPressEnter={() => void pair()} />
                  <Button type="primary" loading={busy} disabled={!validPairingCode}
                    onClick={() => void pair()}>确认配对</Button>
                </div>
                {pairingError && <p role="alert" className="action-error">{pairingError}</p>}
              </>
            )}
          </section>
        )}
        {pairingNotice && <p role="status" className="nearby-pairing-notice">{pairingNotice}</p>}
        <NearbyDeviceList count={nearbyReceivers.length}>
          {nearbyReceivers.map(device => {
            const address = device.ip + ':' + device.clipboard_port
            const saved = targets.find(target => addressOf(target) === address)
            return <NearbyDeviceCard key={address} name={device.name.trim() || 'ClipShare'} address={address}
              status={saved?.paired ? '已配对' : saved ? '已添加' : undefined}
              disabled={Boolean(saved) || busy} onChoose={() => {
                setEditing(undefined)
                setDraft(address)
                setName(Array.from(device.name).slice(0, 32).join(''))
                setError('')
                setNearbyOpen(false)
              }}
              pairDisabled={busy} onPair={saved?.paired ? undefined : event => openNearbyDevice(device, event.currentTarget)} />
          })}
        </NearbyDeviceList>
      </Modal>
      <div className="send-panel-heading">
        <h3 id="send-heading">接收设备</h3>
        <div className="nearby-heading">
          {active && <span className="send-online" data-online={online > 0}>{online}/{selectedAddresses.length} 台已连接</span>}
          <Button size="small" icon={<SearchOutlined aria-hidden="true" />} disabled={busy} onClick={() => {
            setNearbyOpen(true)
            void nearby.scan()
          }}>附近设备</Button>
          <Button size="small" disabled={busy || !targets.length} onClick={() => setGroupsOpen(true)}>管理分组</Button>
        </div>
      </div>
      {groups.length > 0 && (
        <Select className="send-group-picker" aria-label="选择设备分组" value={undefined} virtual={false}
          placeholder="按分组勾选接收设备" disabled={busy}
          options={groups.map(group => ({ value: group.name, label: `${group.name} · ${group.targets.length} 台` }))}
          onChange={name => {
            const group = groups.find(group => group.name === name)
            if (group) void changePush('set_push_targets', group.targets.map(addressOf))
          }}
        />
      )}
      <Modal open={groupsOpen} title="设备分组" onCancel={() => setGroupsOpen(false)} footer={null}>
        <p className="hint">把当前勾选的设备保存为一组，也可以从托盘直接发送给这一组。</p>
        <div className="send-group-form">
          <Input maxLength={32} value={groupName} placeholder="例如：办公室" aria-label="分组名称"
            onChange={event => setGroupName(event.target.value)} />
          <Button type="primary" disabled={busy || !groupName.trim() || !selectedAddresses.length}
            onClick={() => void saveGroup(groupName)}>
            {groups.some(group => group.name === groupName.trim()) ? '更新同名分组' : '保存当前勾选'}
          </Button>
        </div>
        {groups.map(group => <div className="send-group-form" key={group.name}>
          <span>{group.name} · {group.targets.length} 台</span>
          <Button size="small" disabled={busy} onClick={() => void saveGroup(group.name, true)}>删除分组</Button>
        </div>)}
        {error && <p role="alert" className="action-error">{error}</p>}
      </Modal>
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
                  {target.paired && <span className="send-status">已配对</span>}
                </Checkbox>
                <div className="send-target-actions">
                  <span aria-live="polite">
                    {peer && <span className="send-status" data-state={peer.phase === 'connected' && peer.detail ? 'attention' : peer.phase}>
                      {pushStatus[peer.phase]}{peer.phase === 'connected' && (peer.detail
                        ? ' · 写入失败'
                        : peer.delivered > 0 && ` · 已推送 ${peer.delivered}`)}
                    </span>}
                    {(waiting || result) && (
                      <span className="send-status" data-state={waiting ? undefined : result?.state}>
                        {waiting ? '发送中' : result && deliveryStatus[result.state]}
                      </span>
                    )}
                  </span>
                  {result && result.state !== 'sent' && !waiting && report && (
                    <Button size="small" disabled={busy} onClick={() => void send(target)}>重试上批</Button>
                  )}
                  <Button size="small" type="text" disabled={busy} aria-label={`编辑 ${label} 的名称`}
                    icon={<EditOutlined aria-hidden="true" />}
                    onClick={() => { setEditing(address); setDraft(address); setName(target.name ?? '') }}
                  />
                  <Button size="small" type="text" disabled={busy} aria-label={`移除 ${label}`}
                    icon={<CloseOutlined aria-hidden="true" />}
                    title={`移除 ${label}`}
                    onClick={() => void removeTarget(target)}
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
      {notice && (
        <div className="send-undo">
          <span role="status" className="hint">{notice}</span>
          {removed && !targets.some(target => addressOf(target) === addressOf(removed.target)) && (
            <Button type="link" size="small" disabled={busy} onClick={() => void undoRemoval()}>撤销移除</Button>
          )}
        </div>
      )}
      <div className="send-actions">
        <span className="hint" aria-live="polite">
          {active ? (push.state.paused ? '临时暂停中 · 连接保留，复制内容不会补发' : '勾选的设备会接收新复制的内容') : `${paused ? '已暂停 · ' : ''}已选 ${selectedAddresses.length} 台${report ? ` · 上次发送 ${report.label}` : ''}`}
        </span>
        <div className="send-controls">
          {active ? (
            <>
              <Button disabled={busy} onClick={() => void toggleTemporaryPause()}>
                {push.state.paused ? '立即恢复' : '暂停 10 分钟'}
              </Button>
              <Button icon={<PauseOutlined aria-hidden="true" />} disabled={busy} onClick={() => void changePush('pause_push')}>
                停止推送
              </Button>
            </>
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
