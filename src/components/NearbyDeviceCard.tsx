import { CheckOutlined, DesktopOutlined } from '@ant-design/icons'
import { Button } from 'antd'
import type { MouseEvent, ReactNode } from 'react'
import { VISIBLE_RADAR_DEVICES } from './NearbyScanStatus'

export function NearbyDeviceList({ count, children }: { count: number; children: ReactNode }) {
  if (count === 0) return null
  const overflow = count - VISIBLE_RADAR_DEVICES
  return (
    <details className="nearby-device-details">
      <summary>{overflow > 0 ? `查看全部 ${count} 台设备` : '查看设备地址'}</summary>
      <ul className="nearby-devices" aria-label="已发现设备">{children}</ul>
    </details>
  )
}

export function NearbyDeviceCard({ name, address, status, disabled, selected, onChoose, onPair, pairDisabled }: {
  name: string
  address: string
  status?: string
  disabled?: boolean
  selected?: boolean
  onChoose: () => void
  onPair?: (event: MouseEvent<HTMLElement>) => void
  pairDisabled?: boolean
}) {
  return (
    <li className="nearby-device" data-selected={selected}>
      <button className="nearby-device-target" type="button" disabled={disabled}
        aria-pressed={selected} onClick={onChoose}>
        <span className="nearby-device-icon" aria-hidden="true"><DesktopOutlined /></span>
        <span className="nearby-device-copy">
          <strong title={name}>{name}</strong>
          <span title={address}>{address}</span>
          {status && <small>{status}</small>}
        </span>
        {selected && <CheckOutlined className="nearby-device-check" aria-hidden="true" />}
      </button>
      {onPair && (
        <Button size="small" aria-label={`配对 ${name}`} disabled={pairDisabled}
          onClick={onPair}>配对</Button>
      )}
    </li>
  )
}
