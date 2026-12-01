import React, { useSyncExternalStore } from 'react'
import ReactDOM from 'react-dom/client'
import { ConfigProvider } from 'antd'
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
      token: {
        motion,
        colorPrimary: '#5141bd',
        colorText: '#202039',
        colorBorder: '#cbcbd8',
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
