import React, { useLayoutEffect, useState } from 'react'
import ReactDOM from 'react-dom/client'
import { ConfigProvider, theme } from 'antd'
import zhCN from 'antd/locale/zh_CN'
import App from './App'
import { ClipboardInbox } from './components/ClipboardInbox'
import { QuickTransferPopup } from './components/QuickTransferPopup'
import './index.css'
import './workspace.css'

const colorModeKey = 'clipshare.color-mode'
const view = new URLSearchParams(window.location.search)
const inboxView = view.get('view') === 'inbox'
const quickPopupView = view.get('view') === 'quick-popup'
type ColorMode = 'dark' | 'light'

function readColorMode(): ColorMode {
  try {
    return window.localStorage.getItem(colorModeKey) === 'light' ? 'light' : 'dark'
  } catch {
    return 'dark'
  }
}

function Root() {
  const [mode, setMode] = useState(readColorMode)
  const light = mode === 'light'

  useLayoutEffect(() => {
    document.documentElement.dataset.colorMode = mode
    if (inboxView || quickPopupView) return
    try {
      window.localStorage.setItem(colorModeKey, mode)
    } catch {
      // The theme still applies for this session if local storage is unavailable.
    }
  }, [mode])

  useLayoutEffect(() => {
    if (!inboxView && !quickPopupView) return
    if (inboxView) document.documentElement.dataset.inboxView = view.get('acrylic') === '1' ? 'acrylic' : 'solid'
    const syncTheme = (event: StorageEvent) => {
      if (event.key === colorModeKey) setMode(readColorMode())
    }
    window.addEventListener('storage', syncTheme)
    return () => window.removeEventListener('storage', syncTheme)
  }, [])

  if (inboxView) return <ClipboardInbox />

  return (
    <ConfigProvider locale={zhCN} button={{ autoInsertSpace: false }} theme={{
      algorithm: light ? theme.defaultAlgorithm : theme.darkAlgorithm,
      token: {
        colorPrimary: light ? '#5141bd' : '#7052cd',
        colorText: light ? '#21243c' : '#e4edf7',
        colorTextPlaceholder: light ? '#557086' : '#8a9eb4',
        colorBgContainer: light ? '#fff' : '#151927',
        colorBgElevated: light ? '#fff' : '#17263a',
        colorBgBase: light ? '#f2f7fa' : '#0b0d16',
        colorBorder: light ? '#cbd1e6' : '#3b425c',
        borderRadius: 8,
        fontFamily: '"Segoe UI", "Microsoft YaHei UI", "Microsoft YaHei", sans-serif',
        motionDurationFast: '120ms',
        motionDurationMid: '160ms',
      },
    }}>
      {quickPopupView
        ? <QuickTransferPopup />
        : <App lightMode={light} onToggleTheme={() => setMode(light ? 'dark' : 'light')} />}
    </ConfigProvider>
  )
}

ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    <Root />
  </React.StrictMode>,
)
