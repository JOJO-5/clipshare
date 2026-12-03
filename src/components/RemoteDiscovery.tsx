import { useEffect, useState, type FormEvent } from 'react'
import { Button, Input } from 'antd'
import type { useNearby } from '../nearby'

export function RemoteDiscovery({ nearby, disabled }: { nearby: ReturnType<typeof useNearby>; disabled?: boolean }) {
  const [draft, setDraft] = useState(nearby.remoteScope)
  useEffect(() => setDraft(nearby.remoteScope), [nearby.remoteScope])

  const locked = nearby.scanning || disabled
  const submit = async (event: FormEvent) => {
    event.preventDefault()
    if (locked) return
    const saved = await nearby.scan(draft.trim())
    if (saved !== undefined) setDraft(saved)
  }

  return (
    <details className="remote-discovery">
      <summary>补充搜索范围{nearby.remoteScope && <span>{nearby.remoteScope}</span>}</summary>
      <p className="hint">自动搜索未找到设备时，可补充一个可互通的网段或 IP。</p>
      <form className="remote-discovery-form" onSubmit={event => void submit(event)}>
        <Input value={draft} onChange={event => setDraft(event.target.value)} disabled={locked}
          aria-label="跨网段搜索范围" placeholder="例如 192.168.9.0/24" autoComplete="off" spellCheck={false} />
        <Button htmlType="submit" size="small" disabled={locked || (!draft.trim() && !nearby.remoteScope)}>
          {!draft.trim() && nearby.remoteScope ? '清除范围' : '保存并搜索'}
        </Button>
      </form>
    </details>
  )
}
