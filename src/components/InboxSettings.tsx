import { InboxOutlined } from '@ant-design/icons'
import { useEffect, useState, type KeyboardEvent } from 'react'
import { Button, Input } from 'antd'
import { invoke } from '@tauri-apps/api/core'
import { errorText } from '../connection'

type ShortcutStatus = {
  shortcut: string
  active: boolean
  default_shortcut: string
}

export function InboxSettings() {
  const [shortcut, setShortcut] = useState<ShortcutStatus | null>()
  const [editing, setEditing] = useState(false)
  const [candidate, setCandidate] = useState('')
  const [saving, setSaving] = useState(false)
  const [opening, setOpening] = useState(false)
  const [error, setError] = useState('')
  const [notice, setNotice] = useState('')

  useEffect(() => {
    let active = true
    void invoke<ShortcutStatus | null>('get_clipboard_inbox_shortcut').then(
      status => { if (active) setShortcut(status) },
      () => {
        if (!active) return
        setShortcut(null)
        setError('无法读取全局快捷键状态。')
      },
    )
    return () => { active = false }
  }, [])

  const endEditing = () => {
    setEditing(false)
    setCandidate('')
    setError('')
  }

  const capture = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === 'Tab' || event.nativeEvent.isComposing) return
    event.preventDefault()
    if (event.key === 'Escape') {
      endEditing()
      return
    }
    if (event.repeat || ['Control', 'Alt', 'Shift', 'Meta'].includes(event.key)) return
    const key = event.key.toUpperCase()
    if (event.metaKey || (!event.ctrlKey && !event.altKey) || !/^(?:[A-Z0-9]|F(?:[1-9]|10|11))$/.test(key)) {
      setCandidate('')
      setError('请按 Ctrl 或 Alt，再搭配字母、数字或 F1–F11。')
      return
    }
    setCandidate([event.ctrlKey && 'Ctrl', event.altKey && 'Alt', event.shiftKey && 'Shift', key].filter(Boolean).join('+'))
    setError('')
  }

  const apply = async (value: string | null) => {
    setSaving(true)
    setError('')
    setNotice('')
    try {
      setShortcut(await invoke<ShortcutStatus>('set_clipboard_inbox_shortcut', { shortcut: value }))
      endEditing()
      setNotice(value ? '已保存，新快捷键已生效' : '已恢复默认快捷键')
    } catch (cause) {
      setError(errorText(cause))
    } finally {
      setSaving(false)
    }
  }

  const open = async () => {
    setOpening(true)
    setError('')
    try {
      await invoke('open_clipboard_inbox')
    } catch (cause) {
      setError(errorText(cause))
    } finally {
      setOpening(false)
    }
  }

  return (
    <section className="inbox-settings" aria-labelledby="inbox-settings">
      <div>
        <h2 id="inbox-settings"><InboxOutlined /> 剪贴板收件箱</h2>
        <p className="hint" role="status">
          {shortcut
            ? <>全局快捷键 <kbd>{shortcut.shortcut}</kbd>{!shortcut.active && ' · 未启用'}</>
            : shortcut === null ? '可通过按钮或系统托盘打开' : '正在读取快捷键…'}
        </p>
      </div>
      <div className="inbox-settings-controls">
        {shortcut && !editing && <Button htmlType="button" onClick={() => {
          setError('')
          setNotice('')
          setEditing(true)
        }}>修改快捷键</Button>}
        <Button htmlType="button" loading={opening} disabled={saving} onClick={() => void open()}>
          打开收件箱
        </Button>
      </div>
      {editing && shortcut && <div className="inbox-shortcut-editor">
        <Input autoFocus readOnly disabled={saving} value={candidate} placeholder="按下新组合键"
          aria-label="录入新快捷键" onKeyDown={capture} />
        <Button htmlType="button" type="primary" loading={saving} disabled={!candidate}
          onClick={() => void apply(candidate)}>应用快捷键</Button>
        <Button htmlType="button" disabled={saving || (shortcut.active && shortcut.shortcut === shortcut.default_shortcut)}
          onClick={() => void apply(null)}>恢复默认</Button>
        <Button htmlType="button" disabled={saving} onClick={endEditing}>取消</Button>
      </div>}
      {error && <p role="alert" className="action-error">{error}</p>}
      {notice && <p role="status" className="hint inbox-shortcut-notice">{notice}</p>}
    </section>
  )
}
