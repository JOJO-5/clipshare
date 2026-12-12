import { CheckOutlined } from '@ant-design/icons'
import type { CSSProperties } from 'react'
import type { NearbyDevice } from '../nearby'

const radarPoints = [
  [94, 19], [6, 19], [94, 68], [6, 68], [50, 4], [50, 86],
] as const

export const VISIBLE_RADAR_DEVICES = radarPoints.length

type BubbleAction = {
  label: string
  selected?: boolean
  paired?: boolean
  disabled?: boolean
  onActivate: (button: HTMLButtonElement) => void
}

export type RadarTransferPhase = 'waiting' | 'transferring' | 'saving' | 'complete' | 'interrupted'

export function NearbyScanStatus({ scanning, error, devices, empty, actionHint, getAction, transferPhase, percent, keepSelectedVisible }: {
  scanning: boolean
  error: string
  devices: NearbyDevice[]
  empty: string
  actionHint: string
  getAction: (device: NearbyDevice) => BubbleAction
  percent?: number
  transferPhase?: RadarTransferPhase
  keepSelectedVisible?: boolean
}) {
  const count = devices.length
  const bubbles = devices.slice(0, VISIBLE_RADAR_DEVICES).map(device => ({ device, action: getAction(device) }))
  if (keepSelectedVisible && !bubbles.some(({ action }) => action.selected)) {
    const selected = devices.slice(VISIBLE_RADAR_DEVICES).map(device => ({ device, action: getAction(device) }))
      .find(({ action }) => action.selected)
    if (selected) bubbles[VISIBLE_RADAR_DEVICES - 1] = selected
  }
  const destination = transferPhase ? radarPoints[bubbles.findIndex(({ action }) => action.selected)] : undefined
  const link = destination && {
    '--radar-link-length': `${Math.hypot(destination[0] - 50, destination[1] - 50)}%`,
    '--radar-link-angle': `${Math.atan2(destination[1] - 50, destination[0] - 50)}rad`,
  } as CSSProperties | undefined
  const showDiscovery = scanning || count > 0
  const state = scanning ? 'scanning' : count > 0 ? 'found' : error ? 'error' : 'empty'
  const statusDetail = count === 0 ? '本地网络与已知网段'
    : scanning ? `已发现 ${count} 台 · ${actionHint}` : actionHint
  return (
    <div className="nearby-status" data-state={state}>
      {showDiscovery && (
        <div className="nearby-radar-visual">
          <div className="nearby-radar-plane">
            <span className="nearby-radar-sweep" aria-hidden="true" />
            <span className="nearby-radar-wave" aria-hidden="true" />
            {link && <span key={transferPhase} className="nearby-radar-link" data-phase={transferPhase} style={link} aria-hidden="true" />}
            <span className="nearby-radar-center" aria-hidden="true">本机</span>
            {bubbles.map(({ device, action }, index) => {
              const name = device.name.trim() || 'ClipShare'
              return (
                <button key={device.ip} type="button" className="nearby-radar-point"
                  aria-label={action.label} aria-pressed={action.selected} title={action.label + ' · ' + device.ip}
                  data-transfer={action.selected ? transferPhase : undefined}
                  disabled={action.disabled}
                  style={{ left: `${radarPoints[index][0]}%`, top: `${radarPoints[index][1]}%` }}
                  onClick={event => action.onActivate(event.currentTarget)}>
                  {action.selected && transferPhase === 'transferring' && percent !== undefined &&
                    <svg className="radar-progress" viewBox="0 0 44 44" aria-hidden="true">
                      <circle cx="22" cy="22" r="20" pathLength="100" strokeDasharray={percent + ' 100'} />
                    </svg>}
                  <span className="nearby-radar-monitor"  aria-hidden="true" />
                  <span className="nearby-radar-name">{name}</span>
                  {action.paired && <span className="nearby-radar-paired" aria-hidden="true"><CheckOutlined /></span>}
                  {action.selected && <span className="nearby-radar-selected" aria-hidden="true"><CheckOutlined /></span>}
                </button>
              )
            })}
          </div>
        </div>
      )}
      <div className={showDiscovery ? 'nearby-scan-copy' : undefined} role="status" aria-atomic="true">
        {showDiscovery ? (
          <>
            <strong>{scanning ? '正在查找设备' : `找到 ${count} 台设备`}</strong>
            <span data-warning={Boolean(error)}>{error || statusDetail}</span>
          </>
        ) : error || empty}
      </div>
    </div>
  )
}
