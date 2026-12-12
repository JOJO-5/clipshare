import { useCallback, useEffect, useRef, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import type { SendTarget } from './connection'

export const QUICK_PORT = 9528

type IncomingTransfer = {
  id: number
  peer: string
  file: {
    name: string
    bytes: number
    batch?: { files: number; directories: number; root_count: number; roots: string[] }
  }
  received: number
  phase: 'waiting' | 'receiving' | 'complete' | 'declined' | 'failed' | 'interrupted'
  detail: string | null
  file_progress?: QuickFile
  completed_files: number
  failed_files: number
  can_reveal: boolean
  unread: boolean
  verified_sender?: number[]
  auto_received: boolean
}

type Snapshot = {
  receiving: boolean
  incoming: IncomingTransfer | null
  explorer: boolean
  draft: { id: number; path: string; destination: SendTarget | null; error: string | null } | null
  recent_target: SendTarget | null
}

export type QuickPreferences = {
  directory: string
  custom_directory: boolean
  favorites: (SendTarget & { name: string })[]
  auto_senders: { key_id: number[]; name: string }[]
  menu_error: string | null
}

export type QuickFile = {
  index: number
  name: string
  total: number
  done: number
  phase: 'pending' | 'verifying' | 'transferring' | 'complete' | 'failed'
  detail: string | null
}

export type QuickProgress = {
  sent: number
  total: number
  waiting: boolean
  reconnecting: boolean
  file?: QuickFile
  files?: QuickFile[]
}

export type QuickSendResult = {
  complete: boolean
  retry_id: number[] | null
  detail: string | null
  files?: QuickFile[]
}

export function useQuickTransfer() {
  const [state, setState] = useState<Snapshot>({
    receiving: false, incoming: null, explorer: false,
    draft: null, recent_target: null,
  })
  const request = useRef(0)
  const refresh = useCallback(async () => {
    const id = ++request.current
    const snapshot = await invoke<Snapshot>('get_quick_transfer')
    if (id === request.current) setState(snapshot)
  }, [])

  useEffect(() => {
    let cancelled = false
    let unlisten: (() => void) | undefined
    const update = () => { void refresh().catch(() => undefined) }
    void listen('quick-transfer-changed', update).then(dispose => {
      if (cancelled) {
        dispose()
      } else {
        unlisten = dispose
        update()
      }
    }).catch(() => { if (!cancelled) update() })
    return () => {
      cancelled = true
      request.current++
      unlisten?.()
    }
  }, [refresh])

  return { state, refresh }
}

export function fileSize(bytes: number) {
  const units = ['B', 'KB', 'MB', 'GB', 'TB', 'PB']
  let size = bytes
  let unit = 0
  while (size >= 1024 && unit < units.length - 1) {
    size /= 1024
    unit++
  }
  return `${size.toLocaleString('zh-CN', { maximumFractionDigits: unit ? 1 : 0 })} ${units[unit]}`
}

export function progressPercent(done: number, total: number) {
  return total ? Math.min(100, Math.floor(done / total * 100)) : 100
}
