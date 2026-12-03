import { useRef, useState } from 'react'
import transferArt from '../assets/lan-transfer.webp'
import type { ConnectionPresentation } from './StatusIndicator'

export type TransferPulse = { id: number; direction: 'send' | 'recv' }

export function ConnectionHero({ status, transferPulse }: { status: ConnectionPresentation; transferPulse?: TransferPulse }) {
  const initialPulse = useRef(transferPulse)
  const [finishedPulse, setFinishedPulse] = useState<number>()
  const pulse = transferPulse !== initialPulse.current && transferPulse?.id !== finishedPulse ? transferPulse : undefined

  return (
    <div className="connection-hero" data-phase={status.phase}>
      <div className="transfer-stage" aria-hidden="true">
        <img src={transferArt} className="transfer-art" alt="" />
        <div className="transfer-node transfer-node-local"><i className="transfer-radar" /></div>
        <div className="transfer-node transfer-node-remote"><i className="transfer-radar" /></div>
        <div className="transfer-beam">
          <i />
        </div>
        {pulse && (
          <div key={pulse.id} className="transfer-burst" data-direction={pulse.direction}>
            <div className="transfer-path"><i className="transfer-packet" /></div>
            <i className="transfer-impact" onAnimationEnd={() => setFinishedPulse(pulse.id)} />
          </div>
        )}
      </div>
      <div className="hero-copy">
        <h2>设备连接</h2>
        {status.phase === 'idle'
          ? <p>在同一局域网内同步文本、图片和文件。</p>
          : <p className="hero-state"><span aria-hidden="true" />{status.label}</p>}
      </div>
    </div>
  )
}
