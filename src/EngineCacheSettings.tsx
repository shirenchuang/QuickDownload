import { useState } from 'react'
import { api, message } from './api'
import { formatSize } from './size-limits'
import { Icon } from './ui'

type Usage = Awaited<ReturnType<typeof api.engineCacheUsage>>

export function EngineCacheSettings({ enabled, onEnabledChange }: {
  enabled: boolean
  onEnabledChange: (enabled: boolean) => void
}) {
  const [usage, setUsage] = useState<Usage>()
  const [working, setWorking] = useState<'read' | 'clear'>()
  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')

  async function maintain(action: 'read' | 'clear') {
    if (working) return
    setWorking(action)
    setNotice('')
    setError('')
    try {
      if (action === 'read') {
        setUsage(await api.engineCacheUsage())
      } else {
        const removed = await api.clearEngineCache()
        setUsage({ files: 0, bytes: 0 })
        setNotice(removed.files ? `已清理 ${removed.files} 个缓存文件 · ${formatSize(removed.bytes)}` : '解析缓存已清空。')
      }
    } catch (failure) {
      setError(message(failure))
    } finally {
      setWorking(undefined)
    }
  }

  return <details className="connection-tuning" onToggle={event => {
    if (event.currentTarget.open) void maintain('read')
  }}>
    <summary>yt-dlp 解析缓存</summary>
    <label className="checkline">
      <input type="checkbox" checked={enabled} onChange={event => onEnabledChange(event.currentTarget.checked)} />
      使用解析缓存
    </label>
    <p className="connection-hint">缓存可加快重复解析。保存设置后，新的解析和下载会采用这里的选择。</p>
    {!notice && usage && <p className="connection-hint" role="status">
      {usage.files ? `${usage.files} 个缓存文件 · ${formatSize(usage.bytes)}` : '解析缓存为空。'}
    </p>}
    <div className="settings-actions">
      <button className="secondary-button" type="button" disabled={Boolean(working)}
        onClick={() => void maintain('read')}><Icon name="retry" />{working === 'read' ? '正在读取…' : '刷新缓存大小'}</button>
      <button className="secondary-button" type="button" disabled={Boolean(working)}
        onClick={() => void maintain('clear')}>{working === 'clear' ? '正在清理…' : '清理解析缓存'}</button>
    </div>
    {notice && <p className="connection-hint" role="status">{notice}</p>}
    {error && <p className="dialog-error" role="alert">{error}</p>}
  </details>
}
