import { useEffect, useRef, useState } from 'react'
import transferArt from '../assets/lan-transfer.webp'
import type { ConnectionPresentation } from './StatusIndicator'

interface Props {
  status: ConnectionPresentation
  lastTransfer?: string
}

export function ConnectionHero({ status, lastTransfer }: Props) {
  const priorTransfer = useRef(lastTransfer)
  const [pulse, setPulse] = useState(0)
  useEffect(() => {
    if (lastTransfer && priorTransfer.current !== lastTransfer && status.phase === 'connected') {
      setPulse(previous => previous + 1)
    }
    priorTransfer.current = lastTransfer
  }, [lastTransfer, status.phase])

  return (
    <div className="connection-hero" data-phase={status.phase}>
      <div className="transfer-stage" aria-hidden="true">
        <img src={transferArt} className="transfer-art" alt="" />
        <div className="transfer-ring transfer-ring-local" />
        <div className="transfer-ring transfer-ring-remote" />
        <div className="transfer-beam">
          <i />
          {status.phase === 'connected' && pulse > 0 && <b key={pulse} className="transfer-packet" />}
        </div>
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
