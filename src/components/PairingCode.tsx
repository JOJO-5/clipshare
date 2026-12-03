import { useEffect, useState } from 'react'
import { Button, Modal } from 'antd'
import { invoke } from '@tauri-apps/api/core'
import { errorText } from '../connection'

export function PairingCode() {
  const [open, setOpen] = useState(false)
  const [offer, setOffer] = useState<{ code: string; until: number }>()
  const [error, setError] = useState('')
  const [loading, setLoading] = useState(false)

  useEffect(() => {
    if (!offer) return
    const expiration = window.setTimeout(() => setOffer(undefined), Math.max(0, offer.until - Date.now()))
    return () => window.clearTimeout(expiration)
  }, [offer])

  const generate = async () => {
    setLoading(true)
    setOffer(undefined)
    setError('')
    try {
      const result = await invoke<{ code: string; expires_in: number }>('create_pairing_code')
      setOffer({ code: result.code, until: Date.now() + result.expires_in * 1000 })
    } catch (cause) {
      setError(errorText(cause))
    } finally {
      setLoading(false)
    }
  }

  return (
    <>
      <Button size="small" onClick={() => { setOpen(true); if (!offer && !loading) void generate() }}>配对接收设备</Button>
      <Modal title="配对本机" open={open} onCancel={() => setOpen(false)} footer={null}>
        <p className="hint">在发送端打开「附近设备」，选中这台设备并输入下面的配对码。配对码 2 分钟内有效，只能使用一次。</p>
        {offer && <output className="pairing-code">{offer.code}</output>}
        {error && <p role="alert" className="action-error">{error}</p>}
        {!offer && !error && !loading && <p role="status" className="hint">配对码已过期。</p>}
        <Button size="small" loading={loading} onClick={() => void generate()}>生成新配对码</Button>
      </Modal>
    </>
  )
}
