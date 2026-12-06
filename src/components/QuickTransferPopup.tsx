import { useEffect, useState } from 'react'
import { CloseOutlined, InboxOutlined } from '@ant-design/icons'
import { Button } from 'antd'
import { invoke } from '@tauri-apps/api/core'
import { errorText } from '../connection'
import { fileSize, useQuickTransfer } from '../quickTransfer'
import './quickTransferPopup.css'

export function QuickTransferPopup() {
  const { state } = useQuickTransfer()
  const incoming = state.incoming?.phase === 'waiting' ? state.incoming : null
  const [busy, setBusy] = useState<'receive' | 'decline'>()
  const [error, setError] = useState('')

  useEffect(() => { setError('') }, [incoming?.id])

  const dismiss = () => {
    if (busy) return
    void invoke('dismiss_quick_popup').catch(cause => setError(errorText(cause)))
  }

  const decide = async (accept: boolean) => {
    if (!incoming || busy) return
    setBusy(accept ? 'receive' : 'decline')
    setError('')
    try {
      await invoke('decide_quick_transfer', { id: incoming.id, accept })
    } catch (cause) {
      setError(errorText(cause))
    } finally {
      setBusy(undefined)
    }
  }

  return (
    <main key={incoming?.id ?? 'waiting'} className="quick-popup" data-request={incoming ? 'ready' : undefined}
      aria-labelledby="quick-popup-title" aria-busy={Boolean(busy)} onKeyDown={event => {
      if (event.key === 'Escape') dismiss()
    }}>
      <header className="quick-popup-header">
        <span className="quick-popup-mark"><InboxOutlined aria-hidden="true" /></span>
        <h1 id="quick-popup-title">收到快传请求</h1>
        <Button type="text" size="small" aria-label="收起快传提醒" title="收起快传提醒" icon={<CloseOutlined />}
          disabled={Boolean(busy)} onClick={dismiss} />
      </header>
      {incoming && <div className="quick-popup-file">
        <strong title={incoming.file.name}>{incoming.file.name}</strong>
        <p className="quick-popup-source">来自 {incoming.peer} · {fileSize(incoming.file.bytes)}</p>
        {incoming.file.batch && <p className="hint">
          {incoming.file.batch.files} 个文件 · {incoming.file.batch.directories} 个文件夹
        </p>}
      </div>}
      {!incoming && <p className="hint" role="status">正在读取快传请求…</p>}
      {error && <p className="quick-popup-error action-error" role="alert">{error}</p>}
      <footer className="quick-popup-actions">
        <Button disabled={!incoming || Boolean(busy)} loading={busy === 'decline'}
          onClick={() => void decide(false)}>拒绝</Button>
        <Button type="primary" disabled={!incoming || Boolean(busy)} loading={busy === 'receive'}
          onClick={() => void decide(true)}>{incoming?.file.batch ? '接收整批' : '接收文件'}</Button>
      </footer>
    </main>
  )
}
