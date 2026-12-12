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
        <p>{{
          idle: '在同一局域网内同步文本、图片和文件。',
          connected: '剪贴板同步已就绪',
          waiting: '设备就绪后即可同步剪贴板',
          connecting: '正在与对方建立连接',
          reconnecting: '请检查网络和对方的接收状态',
          paused: '恢复推送后将继续同步',
          error: '请在传输记录中查看诊断信息',
        }[status.phase]}</p>
      </div>
    </div>
  )
}
