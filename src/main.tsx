import React, { useLayoutEffect, useState, useSyncExternalStore } from 'react'
import ReactDOM from 'react-dom/client'
import { ConfigProvider, theme } from 'antd'
import zhCN from 'antd/locale/zh_CN'
import App from './App'
import './index.css'

const motionPreference = window.matchMedia('(prefers-reduced-motion: reduce)')
const colorModeKey = 'clipshare.color-mode'
type ColorMode = 'dark' | 'light'

function readColorMode(): ColorMode {
  try {
    return window.localStorage.getItem(colorModeKey) === 'light' ? 'light' : 'dark'
  } catch {
    return 'dark'
  }
}

function subscribeToMotion(change: () => void) {
  motionPreference.addEventListener('change', change)
  return () => motionPreference.removeEventListener('change', change)
}

function motionAllowed() {
  return !motionPreference.matches
}

function Root() {
  const motion = useSyncExternalStore(subscribeToMotion, motionAllowed)
  const [mode, setMode] = useState(readColorMode)
  const light = mode === 'light'

  useLayoutEffect(() => {
    document.documentElement.dataset.colorMode = mode
    try {
      window.localStorage.setItem(colorModeKey, mode)
    } catch {
      // The theme still applies for this session if local storage is unavailable.
    }
  }, [mode])

  return (
    <ConfigProvider locale={zhCN} button={{ autoInsertSpace: false }} theme={{
      algorithm: light ? theme.defaultAlgorithm : theme.darkAlgorithm,
      token: {
        motion,
        colorPrimary: light ? '#5141bd' : '#6c56cb',
        colorText: light ? '#142c40' : '#e4edf7',
        colorTextPlaceholder: light ? '#557086' : '#8a9eb4',
        colorBgContainer: light ? '#fff' : '#111d2c',
        colorBgElevated: light ? '#fff' : '#17263a',
        colorBgBase: light ? '#f2f7fa' : '#090e18',
        colorBorder: light ? '#bccfdd' : '#314358',
        borderRadius: 8,
        fontFamily: '"Segoe UI", "Microsoft YaHei UI", "Microsoft YaHei", sans-serif',
        motionDurationFast: '120ms',
        motionDurationMid: '160ms',
      },
    }}>
      <App lightMode={light} onToggleTheme={() => setMode(light ? 'dark' : 'light')} />
    </ConfigProvider>
  )
}

ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    <Root />
  </React.StrictMode>,
)
