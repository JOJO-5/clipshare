import { useState } from 'react'
import { Button, Modal, Progress } from 'antd'
import { CloudDownloadOutlined } from '@ant-design/icons'
import { invoke } from '@tauri-apps/api/core'
import { errorText } from '../connection'
import type { useUpdates } from '../updates'

function formatMegabytes(bytes: number) {
  return (bytes / (1024 * 1024)).toFixed(1)
}

export function UpdatePanel({ updates }: { updates: ReturnType<typeof useUpdates> }) {
  const { info, status, available, check, install } = updates
  const [modal, context] = Modal.useModal()
  const [linkError, setLinkError] = useState('')
  const installing = status.state === 'preparing' || status.state === 'downloading'
    || status.state === 'verifying' || status.state === 'installing'

  const openReleases = async () => {
    setLinkError('')
    try {
      await invoke('open_release_downloads')
    } catch (error) {
      setLinkError('打开发布页失败。' + errorText(error))
    }
  }

  const confirmInstall = async () => {
    if (!available) return
    if (await modal.confirm({
      title: '更新到 ' + available.version,
      content: (available.lightweight ? '轻量更新将沿用已有的 WebView2。' : '') + '下载并校验完成后，ClipShare 会退出并启动安装程序。同步会暂时中断。',
      okText: '下载并更新',
      cancelText: '取消',
    })) await install(available)
  }

  return (
    <section className="update-panel" aria-labelledby="updates-heading">
      {context}
      <div className="update-heading">
        <span className="update-icon" aria-hidden="true"><CloudDownloadOutlined /></span>
        <h2 id="updates-heading">软件更新</h2>
        {info && <span className="muted">当前版本 {info.version}</span>}
      </div>
      {info && !info.supported && <p className="hint">请从 GitHub 下载适用于当前系统的安装包。</p>}
      {status.state === 'current' && <p className="hint" role="status">已是最新正式版。</p>}
      {status.state === 'no_manifest' && <p className="hint" role="status">暂时无法取得 GitHub 更新清单。</p>}
      {linkError && <p className="action-error" role="alert">{linkError}</p>}
      {available && (
        <div className="update-release">
          <strong role="status">发现新版 {available.version}</strong>
          {available.lightweight && <p className="hint">轻量更新 · 复用本机 WebView2 运行时</p>}
          {available.notes && <p className="update-notes">{available.notes}</p>}
        </div>
      )}
      {status.state === 'error' && <p className="action-error" role="alert">{status.message}</p>}
      {status.state === 'preparing' && <p className="hint" role="status">正在确认更新版本…</p>}
      {status.state === 'downloading' && (
        <div role="status" className="update-progress">
          <span className="hint">
            {status.downloaded === 0 ? '正在连接下载服务器…' : (
              `已下载 ${formatMegabytes(status.downloaded)}${status.total ? ' / ' + formatMegabytes(status.total) : ''} MB`
            )}
          </span>
          {status.total ? (
            <Progress
              percent={Math.min(100, Math.floor(status.downloaded / status.total * 100))}
              size="small"
              strokeColor="var(--accent)"
            />
          ) : null}
        </div>
      )}
      {status.state === 'verifying' && <p className="hint" role="status">正在校验安装包签名…</p>}
      {status.state === 'installing' && <p className="hint" role="status">正在启动安装程序…</p>}
      <div className="update-actions">
        {info?.supported && (
          <Button size="small" onClick={() => void check()} disabled={installing} loading={status.state === 'checking'}>
            检查更新
          </Button>
        )}
        {available && (
          <Button size="small" type="primary" onClick={() => void confirmInstall()}>
            {status.state === 'error' ? '重试下载' : '下载并更新'}
          </Button>
        )}
        <Button size="small" type="link" onClick={() => void openReleases()}>查看 GitHub 发布</Button>
      </div>
    </section>
  )
}
