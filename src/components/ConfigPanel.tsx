import { useEffect, useRef, useState } from 'react'
import { Button, Input, InputNumber, Modal, Radio, Select, type InputRef } from 'antd'
import { ArrowRightOutlined, CheckOutlined, CopyOutlined, DesktopOutlined, LoginOutlined, SendOutlined, TeamOutlined } from '@ant-design/icons'
import { invoke } from '@tauri-apps/api/core'
import { DEFAULT_PORT, errorText, parseAddress, type Config, type ConnectionRole, type ConnectionSnapshot } from '../connection'
import { ConnectionHero, type TransferPulse } from './ConnectionHero'
import type { ConnectionPresentation } from './StatusIndicator'
import type { PushController } from '../push'
import { ManualSendPanel } from './ManualSendPanel'
import { PairingCode } from './PairingCode'

interface Props {
  config: Config
  connection: ConnectionSnapshot | null
  connectionStatus: ConnectionPresentation
  push: PushController
  lastTransfer: string | undefined
  transferPulse?: TransferPulse
  onConnectionChange: () => Promise<void>
}

function connectionError(error: unknown) {
  const detail = errorText(error)
  if (/address already in use|only one usage|10048|地址已被使用|端口.*占用/i.test(detail)) {
    return '端口已被占用。请换一个监听端口，再重试。'
  }
  return '操作失败。' + detail
}

const roleLabels: Record<ConnectionRole, string> = {
  server: '等待另一台连接',
  client: '连接另一台',
  receiver: '多设备接收',
  sender: '多设备发送',
}

export function ConfigPanel({ config, connection, connectionStatus, push, lastTransfer, transferPulse, onConnectionChange }: Props) {
  const [role, setRole] = useState<ConnectionRole>(
    config.role === 'client' || config.role === 'receiver' || config.role === 'sender' ? config.role : 'server',
  )
  const [address, setAddress] = useState(config.target_ip ? config.target_ip + ':' + config.target_port : '')
  const [port, setPort] = useState<number | null>(config.port)
  const [addresses, setAddresses] = useState<string[] | null>(null)
  const [selectedIp, setSelectedIp] = useState('')
  const [copiedAddress, setCopiedAddress] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const addressInput = useRef<InputRef>(null)
  const [modal, modalContext] = Modal.useModal()

  const loadAddresses = () => invoke<string[]>('get_local_addresses').then(setAddresses).catch(() => setAddresses([]))

  useEffect(() => {
    void loadAddresses()
  }, [])

  const active = push.state.active || (connection !== null && connection.status !== 'disconnected')
  const manualReady = connection?.endpoint?.role === 'sender'
  const endpoint = active ? connection?.endpoint : null
  const parsedAddress = parseAddress(address)
  const target = parsedAddress ? parsedAddress.ip + ':' + parsedAddress.port : null
  const listener = endpoint?.role === 'server' || endpoint?.role === 'receiver' ? endpoint : null
  const sameEndpoint = endpoint?.role === 'client' ? role === 'client' && endpoint.address === target
    : listener?.role === role && listener.port === port
  const ip = addresses?.includes(selectedIp) ? selectedIp : addresses?.[0]
  const addressPort = listener?.role === role ? listener.port : port
  const localAddress = ip && addressPort ? ip + ':' + addressPort : ''
  const listens = role === 'server' || role === 'receiver'
  const runtimeError = !error && listens && connection?.status === 'disconnected'
    && connection.reason === 'server bind failed'

  const copyAddress = async () => {
    try {
      await invoke('copy_local_text', { text: localAddress })
      setCopiedAddress(localAddress)
      setError('')
    } catch (cause) {
      setError('复制失败。' + errorText(cause))
    }
  }

  const stop = async () => {
    setBusy(true)
    setError('')
    try {
      await invoke('disconnect')
    } catch (cause) {
      setError(connectionError(cause))
    } finally {
      await onConnectionChange()
      setBusy(false)
    }
  }

  const connect = async () => {
    setError('')
    if (role === 'client' && !parsedAddress) {
      setError('请输入有效的地址，例如 192.168.1.20:9527。')
      addressInput.current?.focus()
      return
    }
    if (listens && (port === null || !Number.isInteger(port) || port < 1 || port > 65535)) {
      setError('请输入 1–65535 之间的监听端口。')
      return
    }

    setBusy(true)
    try {
      if (connection?.status === 'connected' || push.state.active) {
        const confirmed = await modal.confirm({
          title: '切换连接',
          content: push.state.active ? '切换后会暂停推送，并断开接收设备。' : role === 'sender' ? '切换后会断开当前连接。你可以在多设备发送里选择接收设备。' : '当前同步将中断，随后使用新的连接设置。',
          okText: '切换连接',
          cancelText: '取消',
        })
        if (!confirmed) {
          const currentRole = connection?.endpoint?.role
          if (currentRole) setRole(currentRole)
          return
        }
      }
      if (role === 'sender') {
        await invoke('enter_manual_sender')
      } else if (listens) {
        await invoke(role === 'receiver' ? 'start_receiver' : 'start_server', { port })
      } else if (parsedAddress) {
        await invoke('connect_to_server', parsedAddress)
      }
    } catch (cause) {
      setError(connectionError(cause))
    } finally {
      await onConnectionChange()
      setBusy(false)
    }
  }

  const stopLabel = endpoint?.role === 'receiver' ? '停止接收'
    : connection?.status === 'connected' ? '断开连接'
      : endpoint?.role === 'server' ? '停止等待' : '停止连接'
  const connectLabel = role === 'client' ? (active ? '切换并连接' : '连接设备')
    : endpoint?.role === role ? '更改监听端口'
      : role === 'receiver' ? (active ? '切换到接收' : '开始接收')
        : active ? '切换到等待' : '开始等待'

  return (
    <section className="connection-panel" data-role={role}>
      {modalContext}
      <ConnectionHero status={connectionStatus} transferPulse={transferPulse} />
      <div className="connection-setup">
        <fieldset className="role-field">
          <legend>连接方式</legend>
          <Radio.Group
            aria-label="连接方式"
            className="role-switch"
            value={role}
            disabled={busy}
            onChange={event => { setRole(event.target.value); setError('') }}
          >
            <Radio.Button value="server"><DesktopOutlined aria-hidden="true" /> {roleLabels.server}</Radio.Button>
            <Radio.Button value="client"><LoginOutlined aria-hidden="true" /> {roleLabels.client}</Radio.Button>
            <Radio.Button value="receiver"><TeamOutlined aria-hidden="true" /> {roleLabels.receiver}</Radio.Button>
            <Radio.Button value="sender"><SendOutlined aria-hidden="true" /> {roleLabels.sender}</Radio.Button>
          </Radio.Group>
          {connection?.endpoint && connection.endpoint.role !== role && (
            <p className="hint role-context" role="status">
              当前为「{roleLabels[connection.endpoint.role]}」，确认切换后生效。
            </p>
          )}
        </fieldset>

        <div hidden={role !== 'sender'}>
          <ManualSendPanel
            initialTargets={config.send_targets}
            groups={config.device_groups}
            push={push}
            ready={manualReady}
            connectionAvailable={connection !== null}
            busy={busy}
            onBusyChange={setBusy}
            onActivate={() => void connect()}
          />
        </div>

        {listens ? (
          <div className="address-card">
            <div className="nearby-heading">
              <div className="address-heading">本机连接地址</div>
              {role === 'receiver' && listener?.role === 'receiver' && <PairingCode />}
            </div>
            <div className="address-row">
              {addresses && addresses.length > 1 ? (
                <Select
                  aria-label="本机连接地址"
                  className="address-select"
                  value={ip}
                  onChange={setSelectedIp}
                  options={addresses.map(value => ({ value, label: addressPort ? value + ':' + addressPort : value }))}
                  getPopupContainer={node => node.parentElement!}
                />
              ) : (
                <span className={localAddress ? 'address-value' : 'muted'}>
                  {localAddress || (addresses === null ? '正在读取地址…' : '暂无可用地址')}
                </span>
              )}
              {localAddress ? (
                <Button
                  onClick={() => void copyAddress()}
                  icon={copiedAddress === localAddress ? <CheckOutlined aria-hidden="true" /> : <CopyOutlined aria-hidden="true" />}
                  aria-live="polite"
                >
                  {copiedAddress === localAddress ? '已复制' : '复制地址'}
                </Button>
              ) : addresses !== null && (
                <Button onClick={() => void loadAddresses()}>刷新地址</Button>
              )}
            </div>
            <p className="hint">
              {role === 'receiver' ? '本机只接收。对方可在「连接另一台」或「多设备发送」中使用此地址。请在可信局域网使用。'
                : endpoint?.role === 'server'
                ? '在另一台设备上选择「连接另一台」，然后粘贴此地址。'
                : '开始等待后，在另一台设备上粘贴此地址。'}
            </p>
            <details className="port-details">
              <summary>监听端口</summary>
              <label htmlFor="listen-port">监听端口</label>
              <InputNumber
                id="listen-port"
                name="port"
                min={1}
                max={65535}
                step={1}
                precision={0}
                value={port}
                disabled={busy}
                onChange={value => { setPort(value); setError('') }}
              />
            </details>
          </div>
        ) : role === 'client' ? (
          <div className="address-card">
            <label className="address-heading" htmlFor="target-address">另一台设备的地址</label>
            <Input
              ref={addressInput}
              id="target-address"
              name="address"
              value={address}
              placeholder="例如 192.168.1.20:9527"
              autoComplete="off"
              spellCheck={false}
              disabled={busy}
              status={error && !parsedAddress ? 'error' : undefined}
              aria-invalid={Boolean(error && !parsedAddress)}
              aria-describedby={error ? 'address-hint connection-error' : 'address-hint'}
              onChange={event => { setAddress(event.target.value); setError('') }}
              onPressEnter={() => { if (!busy && !sameEndpoint && connection) void connect() }}
            />
            <p id="address-hint" className="hint">粘贴对方的连接地址。只输入 IP 时使用端口 {DEFAULT_PORT}。</p>
          </div>
        ) : null}
      </div>

      {(error || runtimeError) && (
        <p id="connection-error" role="alert" className="action-error">{error || '监听端口暂时无法使用。请检查端口后重试。'}</p>
      )}

      {role !== 'sender' && <div className="connection-actions">
        <div className="connection-facts">
          {connection?.status === 'connected' && (connection.peer || endpoint?.role === 'client') && (
            <span>对端 <strong>{connection.peer ?? (endpoint?.role === 'client' && endpoint.address)}</strong></span>
          )}
          {connection?.status === 'connecting' && endpoint?.role === 'client' && <span>目标 {endpoint.address}</span>}
          <span aria-live="polite" className="last-transfer">
            {lastTransfer ?? (role === 'receiver' ? '仅接收，收到的内容会进入本机剪贴板' : '连接后，复制即可同步')}
          </span>
        </div>
        <div className="connection-buttons">
          {active && !push.state.active && <Button onClick={() => void stop()} disabled={busy}>{stopLabel}</Button>}
          {!sameEndpoint && (
            <Button type="primary" icon={<ArrowRightOutlined aria-hidden="true" />} iconPosition="end" disabled={!connection} loading={busy} onClick={() => void connect()}>
              {connectLabel}
            </Button>
          )}
        </div>
      </div>}
    </section>
  )
}
