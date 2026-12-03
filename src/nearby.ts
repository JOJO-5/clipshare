import { useCallback, useRef, useState } from 'react'
import { Channel, invoke } from '@tauri-apps/api/core'
import { errorText } from './connection'

export type NearbyDevice = {
  name: string
  ip: string
  clipboard_port: number | null
  quick_port: number | null
}

type NearbySearch = {
  devices: NearbyDevice[]
  remote_scope: string | null
  error: string | null
}

export function useNearby() {
  const [devices, setDevices] = useState<NearbyDevice[]>([])
  const [scanning, setScanning] = useState(false)
  const [error, setError] = useState('')
  const [remoteScope, setRemoteScope] = useState('')
  const active = useRef(false)
  const lastResults = useRef<NearbyDevice[]>([])

  const scan = useCallback(async (scope?: string) => {
    if (active.current) return
    active.current = true
    setScanning(true)
    setError('')
    setDevices([])
    const found = new Map<string, NearbyDevice>()
    let listening = true
    const progress = new Channel<NearbyDevice>(device => {
      if (!listening || found.has(device.ip)) return
      found.set(device.ip, device)
      setDevices(Array.from(found.values()))
    })
    try {
      const result = await invoke<NearbySearch>('find_nearby_devices', { remoteScope: scope, progress })
      for (const device of result.devices) found.set(device.ip, device)
      const completed = Array.from(found.values())
      lastResults.current = completed
      setDevices(completed)
      const savedScope = result.remote_scope ?? ''
      setRemoteScope(savedScope)
      setError(result.error ?? '')
      return savedScope
    } catch (cause) {
      setDevices(lastResults.current)
      setError(errorText(cause))
    } finally {
      listening = false
      active.current = false
      setScanning(false)
    }
  }, [])

  return { devices, scanning, error, remoteScope, scan }
}
