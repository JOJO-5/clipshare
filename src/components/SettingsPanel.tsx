import { ControlOutlined, WechatOutlined, RocketOutlined } from '@ant-design/icons'
import { useState } from 'react'
import { Button, Form, Input, InputNumber, Switch } from 'antd'
import { invoke } from '@tauri-apps/api/core'
import { errorText, type Config } from '../connection'
import { InboxSettings } from './InboxSettings'

const savedFields = [
  'wechat_session_filter', 'wechat_preview_limit', 'wechat_show_content', 'minimize_to_tray', 'autostart',
] as const
const bytesPerMb = 1024 * 1024
const defaultClipboardLimitMb = 100
const maxClipboardLimitMb = Math.floor(0xffffffff / bytesPerMb)
type SettingsValues = Partial<Omit<Config, 'max_file_size'>> & { clipboard_limit_mb: number }

export function SettingsPanel({ config, onChange, dirty, onDirtyChange, onOpenQuickTransfer }: {
  config: Config
  onChange: (config: Config) => void
  dirty: boolean
  onDirtyChange: (dirty: boolean) => void
  onOpenQuickTransfer: () => void
}) {
  const [form] = Form.useForm<SettingsValues>()
  const clipboardLimitMb = Form.useWatch('clipboard_limit_mb', form)
  const [busy, setBusy] = useState(false)
  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')

  const toggleMonitor = async (enabled: boolean) => {
    setBusy(true)
    setNotice('')
    setError('')
    try {
      await invoke('set_wechat_monitor_enabled', { enabled })
      onChange({ ...config, wechat_enabled: enabled })
      setNotice(enabled ? '微信监听已开启' : '微信监听已关闭')
    } catch (cause) {
      form.setFieldValue('wechat_enabled', config.wechat_enabled)
      setError('微信监听切换失败。' + errorText(cause))
    } finally {
      setBusy(false)
    }
  }

  const save = async ({ clipboard_limit_mb, ...values }: SettingsValues) => {
    setBusy(true)
    setNotice('')
    setError('')
    try {
      const updated = await invoke<Config>('save_preferences', {
        config: { ...config, ...values, max_file_size: clipboard_limit_mb * bytesPerMb },
      })
      form.setFieldsValue({ ...updated, clipboard_limit_mb: updated.max_file_size / bytesPerMb })
      onChange(updated)
      onDirtyChange(false)
      setNotice('设置已保存')
    } catch (cause) {
      setError('保存失败。' + errorText(cause))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Form
      className="settings-panel"
      form={form}
      layout="vertical"
      initialValues={{ ...config, clipboard_limit_mb: config.max_file_size / bytesPerMb }}
      disabled={busy}
      scrollToFirstError={{ block: 'center' }}
      onFinish={values => void save(values)}
      onValuesChange={(changed: Partial<SettingsValues>, values: SettingsValues) => {
        if (!('wechat_enabled' in changed)) {
          onDirtyChange(savedFields.some(field => values[field] !== config[field])
            || values.clipboard_limit_mb !== config.max_file_size / bytesPerMb)
        }
        setNotice('')
        setError('')
      }}
    >
      <div className="settings-groups">
        <InboxSettings />
        <section aria-labelledby="app-settings">
          <h2 id="app-settings"><ControlOutlined /> 常规与剪贴板 <span className="settings-effect">保存后生效</span></h2>
          <Form.Item name="minimize_to_tray" label="关闭或最小化时隐藏到托盘" valuePropName="checked">
            <Switch />
          </Form.Item>
          <Form.Item name="autostart" label="登录 Windows 后自动启动到托盘" valuePropName="checked">
            <Switch />
          </Form.Item>
          <Form.Item name="clipboard_limit_mb" label="剪贴板同步上限（MB）"
            rules={[{ required: true, type: 'integer', min: 1, max: maxClipboardLimitMb,
              message: `请输入正整数。剪贴板协议支持最高 ${maxClipboardLimitMb} MB。` }]}
            extra={<div className="settings-transfer-limit">
              {clipboardLimitMb > defaultClipboardLimitMb && <p className="settings-limit-warning" role="status">
                大文件会占用更多内存，可能传输超时或拖慢后续同步。
              </p>}
              <p>默认 100 MB。发送端和接收端都需允许对应大小。大文件建议使用
                <Button type="link" size="small" htmlType="button" onClick={onOpenQuickTransfer}>文件快传</Button>
              </p>
            </div>}>
            <InputNumber />
          </Form.Item>
        </section>
        <section className="transfer-settings">
          <h2><RocketOutlined /> 文件快传</h2>
          <Button onClick={onOpenQuickTransfer}>打开快传</Button>
          <p className="hint">在快传页管理接收目录、自动接收设备与发送选项。</p>
        </section>
        <section aria-labelledby="wechat-settings">
          <h2 id="wechat-settings"><WechatOutlined /> 微信消息</h2>
          <Form.Item name="wechat_enabled" label={<>监听本机微信 <span className="settings-effect">立即生效</span></>}
            valuePropName="checked" extra="在运行微信的设备上开启。">
            <Switch onChange={enabled => void toggleMonitor(enabled)} />
          </Form.Item>
          <p className="settings-effect">以下选项保存后生效</p>
          <Form.Item
            name="wechat_session_filter"
            label="监听指定个人或群"
            extra="每行填一个名称关键词。留空监听全部。"
          >
            <Input.TextArea rows={2} placeholder="例如 项目工作群" />
          </Form.Item>
          <Form.Item
            name="wechat_preview_limit"
            label="本机通知预览字数上限"
            rules={[{ required: true, type: 'integer', min: 1, max: 200, message: '请输入 1–200 之间的整数。' }]}
          >
            <InputNumber min={1} max={200} precision={0} />
          </Form.Item>
          <Form.Item name="wechat_show_content" label="点击本机通知时显示完整正文" valuePropName="checked">
            <Switch />
          </Form.Item>
        </section>
      </div>
      <div className="settings-actions" hidden={!dirty && !notice && !error && !busy}>
        <Button htmlType="submit" type="primary" loading={busy} disabled={!dirty}>保存设置</Button>
        {error && <span role="alert" className="action-error">{error}</span>}
        <span role="status" className={dirty ? 'muted settings-unsaved' : 'muted'}>
          {dirty ? '有未保存的设置' : notice}
        </span>
      </div>
    </Form>
  )
}
