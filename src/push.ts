import { useCallback, useEffect, useRef, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import type { SendTarget } from './connection'

export type PushPeer = {
  target: SendTarget
  phase: 'connecting' | 'connected' | 'reconnecting'
  delivered: number
  detail: string | null
}

export type PushSnapshot = {
  active: boolean
  peers: PushPeer[]
  selected_targets: SendTarget[]
  error: string | null
  paused?: boolean
}

const idle: PushSnapshot = { active: false, peers: [], selected_targets: [], error: null }

export function usePush() {
  const [state, setState] = useState(idle)
  const request = useRef(0)

  const refresh = useCallback(async () => {
    const id = ++request.current
    const snapshot = await invoke<PushSnapshot>('get_push_state')
    if (id === request.current) setState(snapshot)
  }, [])

  useEffect(() => {
    let cancelled = false
    let stop: (() => void) | undefined
    const reload = () => { void refresh().catch(() => undefined) }
    void listen('push-changed', reload).then(unlisten => {
      if (cancelled) {
        unlisten()
        return
      }
      stop = unlisten
      reload()
    }).catch(() => { if (!cancelled) reload() })
    return () => { cancelled = true; request.current++; stop?.() }
  }, [refresh])

  const change = async (command: 'start_push' | 'set_push_targets' | 'pause_push', targets?: SendTarget[]) => {
    const id = ++request.current
    const snapshot = await invoke<PushSnapshot>(command, targets ? { targets } : undefined)
    if (id === request.current) setState(snapshot)
    await refresh().catch(() => undefined)
  }

  return { state, change }
}

export type PushController = ReturnType<typeof usePush>
