import { useCallback, useEffect, useRef, useState, type KeyboardEvent } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import {
  CheckOutlined, CloseOutlined, CopyOutlined, DeleteOutlined, FileOutlined, FolderOpenOutlined,
  LinkOutlined, PictureOutlined, PushpinFilled, PushpinOutlined, SearchOutlined,
  SnippetsOutlined,
} from '@ant-design/icons'
import { errorText } from '../connection'
import './clipboardInbox.css'

type InboxKind = 'text' | 'link' | 'image' | 'file'
type InboxItem = {
  id: number
  pinned: boolean
  kind: InboxKind
  preview: string
  time: string
  source: string | null
  can_pin: boolean
}
type InboxSnapshot = {
  auto_copy: boolean
  shortcut: string | null
  items: InboxItem[]
}
type Filter = 'all' | 'text' | 'image' | 'file'

const filters: { key: Filter; label: string }[] = [
  { key: 'all', label: '全部' }, { key: 'text', label: '文本与链接' },
  { key: 'image', label: '图片' }, { key: 'file', label: '文件' },
]
const itemTypes = {
  text: { label: '文本', Icon: SnippetsOutlined },
  link: { label: '链接', Icon: LinkOutlined },
  image: { label: '图片', Icon: PictureOutlined },
  file: { label: '文件', Icon: FileOutlined },
}
const itemKey = (item: InboxItem) => `${item.pinned ? 'pin' : 'recent'}-${item.id}`
const timeFormat = new Intl.DateTimeFormat('zh-CN', {
  month: 'numeric', day: 'numeric', hour: '2-digit', minute: '2-digit', hour12: false,
})

function formatTime(value: string) {
  const date = new Date(value)
  return Number.isNaN(date.getTime()) ? value : timeFormat.format(date)
}

export function ClipboardInbox() {
  const [query, setQuery] = useState('')
  const [filter, setFilter] = useState<Filter>('all')
  const [snapshot, setSnapshot] = useState<{ query: string; data: InboxSnapshot }>()
  const [selection, setSelection] = useState<string>()
  const [busy, setBusy] = useState('')
  const [error, setError] = useState('')
  const [notice, setNotice] = useState('')
  const request = useRef(0)
  const opened = useRef(0)
  const queryRef = useRef('')
  const panel = useRef<HTMLElement>(null)
  const input = useRef<HTMLInputElement>(null)
  const closeTimer = useRef<number>()

  const reload = useCallback(async (term = queryRef.current) => {
    const id = ++request.current
    try {
      const data = await invoke<InboxSnapshot>('get_clipboard_inbox', { query: term })
      if (id === request.current) setSnapshot({ query: term, data })
    } catch (cause) {
      if (id === request.current) setError(errorText(cause))
    }
  }, [])

  useEffect(() => {
    let disposed = false
    const stop: (() => void)[] = []
    const register = (event: string, handler: () => void) => {
      void listen(event, handler).then(unlisten => {
        if (disposed) unlisten()
        else stop.push(unlisten)
      }).catch(() => undefined)
    }
    register('clipboard-inbox-opened', () => {
      opened.current++
      window.clearTimeout(closeTimer.current)
      setQuery('')
      queryRef.current = ''
      setFilter('all')
      setSelection(undefined)
      setNotice('')
      setError('')
      input.current?.focus()
      if (!window.matchMedia('(prefers-reduced-motion: reduce)').matches) {
        panel.current?.animate(
          [{ opacity: .72, transform: 'translateY(4px)' }, { opacity: 1, transform: 'translateY(0)' }],
          { duration: 145, easing: 'ease-out' },
        )
      }
      void reload('')
    })
    register('clipboard-received', () => { if (document.hasFocus()) void reload() })
    return () => {
      disposed = true
      request.current++
      window.clearTimeout(closeTimer.current)
      stop.forEach(unlisten => unlisten())
    }
  }, [reload])

  useEffect(() => {
    const timer = window.setTimeout(() => void reload(query), query ? 80 : 0)
    return () => window.clearTimeout(timer)
  }, [query, reload])

  const current = snapshot?.query === query
  const entries = current ? snapshot.data.items : []
  const visible = entries.filter(item => filter === 'all' || item.kind === filter
    || (filter === 'text' && item.kind === 'link'))
  const selected = visible.find(item => itemKey(item) === selection) || visible[0]
  const activeId = selected ? `inbox-${itemKey(selected)}` : undefined

  useEffect(() => {
    if (activeId) document.getElementById(activeId)?.scrollIntoView({ block: 'nearest' })
  }, [activeId])

  const close = async () => {
    window.clearTimeout(closeTimer.current)
    try {
      await invoke('close_clipboard_inbox')
    } catch (cause) {
      setError(errorText(cause))
    }
  }

  const run = async (action: string, operation: () => Promise<void>) => {
    if (busy) return
    setBusy(action)
    setError('')
    setNotice('')
    try {
      await operation()
    } catch (cause) {
      setError(errorText(cause))
    } finally {
      setBusy('')
    }
  }

  const copy = (item: InboxItem) => run('copy', async () => {
    const generation = opened.current
    await invoke('copy_clipboard_inbox_item', { id: item.id, pinned: item.pinned })
    if (generation !== opened.current) return
    setNotice('已复制，回到原窗口粘贴')
    closeTimer.current = window.setTimeout(() => void close(), 380)
  })

  const togglePin = (item: InboxItem) => run('pin', async () => {
    await invoke('toggle_clipboard_inbox_pin', { id: item.id, pinned: item.pinned })
    await reload()
    setNotice(item.pinned ? '已取消置顶' : '已置顶')
  })

  const deleteItem = (item: InboxItem) => run('delete', async () => {
    const generation = opened.current
    const index = visible.indexOf(item)
    const neighbor = visible[index + 1] || visible[index - 1]
    await invoke('delete_clipboard_inbox_item', { id: item.id, pinned: item.pinned })
    if (generation !== opened.current) return
    if (query === queryRef.current) {
      setSelection(current => current && current !== itemKey(item) ? current : neighbor && itemKey(neighbor))
    }
    input.current?.focus()
    await reload()
    if (generation === opened.current) setNotice('已删除记录')
  })

  const toggleAuto = () => run('auto', async () => {
    if (!snapshot) return
    const enabled = !snapshot.data.auto_copy
    await invoke('set_clipboard_inbox_auto_copy', { enabled })
    await reload()
    setNotice(enabled ? '收到后自动同步到本机剪贴板' : '新内容只进收件箱')
  })

  const handleKeys = (event: KeyboardEvent) => {
    if (event.nativeEvent.isComposing || event.keyCode === 229) return
    if (event.key === 'Escape') {
      event.preventDefault()
      void close()
      return
    }
    if (!selected || event.target !== input.current) return
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault()
      const index = visible.indexOf(selected)
      const next = Math.min(visible.length - 1, Math.max(0, index + (event.key === 'ArrowDown' ? 1 : -1)))
      setSelection(itemKey(visible[next]))
    } else if (event.key === 'Enter') {
      event.preventDefault()
      void copy(selected)
    }
  }

  const auto = snapshot?.data.auto_copy

  return (
    <main ref={panel} className="inbox-glass" aria-labelledby="inbox-heading" onKeyDown={handleKeys}>
      <header className="inbox-header">
        <span className="inbox-mark" aria-hidden="true"><SnippetsOutlined /></span>
        <h1 id="inbox-heading">剪贴板收件箱</h1>
        {snapshot?.data.shortcut && <kbd className="inbox-global-key">{snapshot.data.shortcut}</kbd>}
        <button className="inbox-icon-button" type="button" aria-label="关闭收件箱" title="关闭（Esc）" onClick={() => void close()}>
          <CloseOutlined aria-hidden="true" />
        </button>
      </header>

      <div className="inbox-search">
        <SearchOutlined aria-hidden="true" />
        <input ref={input} autoFocus role="combobox" aria-label="搜索收到的内容"
          aria-expanded="true" aria-controls="inbox-results" aria-activedescendant={activeId}
          aria-autocomplete="none" autoComplete="off" spellCheck={false}
          value={query} placeholder="搜索内容、文件名或来源地址"
          onChange={event => {
            queryRef.current = event.target.value
            setQuery(event.target.value)
            setSelection(undefined)
            setError('')
            setNotice('')
          }} />
        {query && <button className="inbox-icon-button" type="button" aria-label="清空搜索" onClick={() => {
          queryRef.current = ''
          setQuery('')
          setSelection(undefined)
          input.current?.focus()
        }}><CloseOutlined aria-hidden="true" /></button>}
      </div>

      <div className="inbox-filters" role="group" aria-label="内容类型">
        {filters.map(({ key, label }) => <button key={key} type="button" aria-pressed={key === filter}
          onClick={() => { setFilter(key); setSelection(undefined) }}>{label}</button>)}
        {current && <span className="inbox-count">{visible.length} 项</span>}
      </div>

      <div className="inbox-content">
        <div id="inbox-results" className="inbox-results" role="listbox" aria-label="收到的内容" aria-busy={!current && !error}>
          {visible.map(item => {
            const { Icon, label } = itemTypes[item.kind]
            return <div key={itemKey(item)} id={`inbox-${itemKey(item)}`} role="option"
              aria-selected={item === selected} className="inbox-item"
              onMouseDown={event => event.preventDefault()}
              onClick={() => { setSelection(itemKey(item)); input.current?.focus() }}
              onDoubleClick={() => void copy(item)}>
              <span className="inbox-kind" data-kind={item.kind} title={label}><Icon aria-hidden="true" /></span>
              <span className="inbox-item-copy">
                <strong title={item.preview}>{item.preview.trim() || '空白文本'}</strong>
                <span>{label} · {item.source || '局域网设备'} · {formatTime(item.time)}</span>
              </span>
              {item.pinned && <span className="inbox-pinned"><PushpinFilled aria-hidden="true" />置顶</span>}
            </div>
          })}
        </div>
        {!visible.length && <div className="inbox-empty" role="status">
          <SnippetsOutlined aria-hidden="true" />
          <strong>{error ? '收件箱暂时不可用' : !current ? '正在读取…' : query || filter !== 'all' ? '没有匹配的内容' : '还没有收到内容'}</strong>
          {current && !error && <span>{query || filter !== 'all' ? '试试其他关键词或内容类型。' : '其它设备发来的剪贴板内容会显示在这里。'}</span>}
        </div>}
      </div>

      <footer className="inbox-footer">
        <div className="inbox-actions">
          <button type="button" className="inbox-mode" role="switch" aria-label="收到后自动同步到本机剪贴板"
            aria-checked={auto ?? false} disabled={auto === undefined || Boolean(busy)} onClick={() => void toggleAuto()}
            title="关闭后，新收到的内容只进收件箱">
            <span className="inbox-switch" aria-hidden="true" />{auto === false ? '仅进收件箱' : '自动同步'}
          </button>
          <div className="inbox-item-actions">
            {selected?.can_pin && <button type="button" disabled={Boolean(busy)} onClick={() => void togglePin(selected)}>
              {selected.pinned ? <PushpinFilled aria-hidden="true" /> : <PushpinOutlined aria-hidden="true" />}
              {selected.pinned ? '取消置顶' : '置顶'}
            </button>}
            {selected?.kind === 'file' && <button type="button" disabled={Boolean(busy)}
              onClick={() => void run('file', () => invoke('reveal_clipboard_inbox_file', { id: selected.id }))}>
              <FolderOpenOutlined aria-hidden="true" />文件位置
            </button>}
            {selected && <button type="button" className="inbox-delete" disabled={Boolean(busy)}
              title="从收件箱删除记录" onClick={() => void deleteItem(selected)}>
              <DeleteOutlined aria-hidden="true" />删除
            </button>}
            <button className="inbox-primary" type="button" disabled={!selected || Boolean(busy)}
              onClick={() => { if (selected) void copy(selected) }}>
              {notice.startsWith('已复制') ? <CheckOutlined aria-hidden="true" /> : <CopyOutlined aria-hidden="true" />}
              {busy === 'copy' ? '复制中' : '复制'}
            </button>
          </div>
        </div>
        <div className="inbox-hints">
          <span><kbd>↑</kbd><kbd>↓</kbd> 选择</span>
          <span><kbd>Enter</kbd> 复制</span>
          <span><kbd>Esc</kbd> 关闭</span>
          <span className="inbox-feedback" role={error ? 'alert' : 'status'}>{error || notice}</span>
        </div>
      </footer>
    </main>
  )
}
