import React, { useSyncExternalStore } from 'react'
import ReactDOM from 'react-dom/client'
import { ConfigProvider, theme } from 'antd'
import zhCN from 'antd/locale/zh_CN'
import App from './App'
import './index.css'

const motionPreference = window.matchMedia('(prefers-reduced-motion: reduce)')

function subscribeToMotion(change: () => void) {
  motionPreference.addEventListener('change', change)
  return () => motionPreference.removeEventListener('change', change)
}

function motionAllowed() {
  return !motionPreference.matches
}

function Root() {
  const motion = useSyncExternalStore(subscribeToMotion, motionAllowed)

  return (
    <ConfigProvider locale={zhCN} button={{ autoInsertSpace: false }} theme={{
      algorithm: theme.darkAlgorithm,
      token: {
        motion,
        colorPrimary: '#238982',
        colorText: '#e4edf7',
        colorTextPlaceholder: '#8a9eb4',
        colorBgContainer: '#111d2c',
        colorBgElevated: '#17263a',
        colorBgBase: '#090e18',
        colorBorder: '#314358',
        borderRadius: 8,
        fontFamily: '"Segoe UI", "Microsoft YaHei UI", "Microsoft YaHei", sans-serif',
        motionDurationFast: '120ms',
        motionDurationMid: '160ms',
      },
    }}>
      <App />
    </ConfigProvider>
  )
}

ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    <Root />
  </React.StrictMode>,
)
