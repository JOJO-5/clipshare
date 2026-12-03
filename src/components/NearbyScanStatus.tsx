import { CheckOutlined } from '@ant-design/icons'
import type { NearbyDevice } from '../nearby'

const radarPoints = [
  [80, 24], [17, 37], [80, 69], [19, 76], [43, 10], [50, 91],
] as const

export const VISIBLE_RADAR_DEVICES = radarPoints.length

type BubbleAction = {
  label: string
  selected?: boolean
  paired?: boolean
  disabled?: boolean
  onActivate: (button: HTMLButtonElement) => void
}

export function NearbyScanStatus({ scanning, error, devices, empty, actionHint, getAction }: {
  scanning: boolean
  error: string
  devices: NearbyDevice[]
  empty: string
  actionHint: string
  getAction: (device: NearbyDevice) => BubbleAction
}) {
  const count = devices.length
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
            <span className="nearby-radar-center" aria-hidden="true">本机</span>
            {devices.slice(0, VISIBLE_RADAR_DEVICES).map((device, index) => {
              const action = getAction(device)
              const name = device.name.trim() || 'ClipShare'
              return (
                <button key={device.ip} type="button" className="nearby-radar-point"
                  aria-label={action.label} aria-pressed={action.selected} title={action.label}
                  disabled={action.disabled}
                  style={{ left: `${radarPoints[index][0]}%`, top: `${radarPoints[index][1]}%` }}
                  onClick={event => action.onActivate(event.currentTarget)}>
                  <span className="nearby-radar-monitor" aria-hidden="true" />
                  <span className="nearby-radar-name">{name}</span>
                  {action.paired && <span className="nearby-radar-paired" aria-hidden="true"><CheckOutlined /></span>}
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
