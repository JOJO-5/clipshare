import { useCallback, useEffect, useRef, useState } from 'react'
import { Channel, invoke } from '@tauri-apps/api/core'
import { errorText } from './connection'

type UpdateInfo = { version: string; supported: boolean }
type Available = { state: 'available'; version: string; notes: string; lightweight?: boolean }
type CheckResult = { state: 'current' | 'no_manifest' } | Available
type Download = {
  state: 'downloading'
  downloaded: number
  total: number | null
}
type Progress = Download | { state: 'verifying' | 'installing' }
type UpdateState = CheckResult | Progress
  | { state: 'idle' | 'checking' | 'preparing' }
  | { state: 'error'; message: string; update?: Available }

export function useUpdates() {
  const [info, setInfo] = useState<UpdateInfo | null>(null)
  const [status, setStatus] = useState<UpdateState>({ state: 'idle' })
  const busy = useRef(false)
  const checked = useRef(false)

  const check = useCallback(async () => {
    if (busy.current) return
    checked.current = true
    busy.current = true
    setStatus({ state: 'checking' })
    try {
      setStatus(await invoke<CheckResult>('check_for_update'))
    } catch (error) {
      setStatus({ state: 'error', message: '检查更新失败。' + errorText(error) })
    } finally {
      busy.current = false
    }
  }, [])

  const install = async (update: Available) => {
    if (busy.current) return
    busy.current = true
    setStatus({ state: 'preparing' })
    const progress = new Channel<Progress>()
    progress.onmessage = event => setStatus(event)
    try {
      await invoke('install_app_update', { version: update.version, progress })
    } catch (error) {
      setStatus({ state: 'error', message: errorText(error), update })
    } finally {
      busy.current = false
    }
  }

  useEffect(() => {
    let disposed = false
    void invoke<UpdateInfo>('get_update_info').then(value => {
      if (!disposed) setInfo(value)
    }).catch(error => {
      if (!disposed) setStatus({ state: 'error', message: '读取更新状态失败。' + errorText(error) })
    })
    return () => { disposed = true }
  }, [])

  useEffect(() => {
    if (!info?.supported) return
    const startup = window.setTimeout(() => {
      if (!checked.current) void check()
    }, 2_000)
    const periodic = window.setInterval(() => void check(), 6 * 60 * 60 * 1_000)
    return () => {
      window.clearTimeout(startup)
      window.clearInterval(periodic)
    }
  }, [check, info?.supported])

  const available = status.state === 'available' ? status
    : status.state === 'error' ? status.update : undefined
  return { info, status, available, check, install }
}
