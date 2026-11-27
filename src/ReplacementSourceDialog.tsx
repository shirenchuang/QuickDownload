import { useState } from 'react'
import type { FormEvent } from 'react'
import { api, message, safeWebUrl } from './api'
import type { MediaItem, Task } from './api'
import { RetryTime, useRetryClock } from './RetryTime'
import { formatDuration, Icon, Modal, Platform } from './ui'

export function ReplacementSourceDialog({ task, onClose, onChoose }: {
  task: Task
  onClose: () => void
  onChoose: (item: MediaItem) => void
}) {
  const [link, setLink] = useState('')
  const [item, setItem] = useState<MediaItem | null>(null)
  const [warnings, setWarnings] = useState<string[]>([])
  const [error, setError] = useState('')
  const [retryAt, setRetryAt] = useState<number>()
  const [analyzing, setAnalyzing] = useState(false)
  const now = useRetryClock([retryAt])
  const waiting = retryAt !== undefined && retryAt > now

  async function analyze(event: FormEvent) {
    event.preventDefault()
    if (analyzing || waiting) return
    const url = safeWebUrl(link.trim())
    if (!url) {
      setError('请输入有效的 HTTP 或 HTTPS 链接。')
      return
    }
    setAnalyzing(true)
    setItem(null)
    setWarnings([])
    setError('')
    setRetryAt(undefined)
    try {
      const result = await api.analyze([url])
      const failure = result.failures?.[0]
      if (failure) {
        setRetryAt(failure.rateLimitedUntil)
        setError(failure.message)
        return
      }
      const [candidate] = result.items
      if (result.playlists?.length || result.items.length > 1 || candidate?.isFlat || candidate?.playlistIndex != null) {
        setError('这个链接指向列表。请使用要替换的单条视频或音频链接。')
        return
      }
      if (!candidate || !safeWebUrl(candidate.url)) {
        setError(result.warnings[0] ?? '这个链接没有可下载的媒体。')
        return
      }
      setItem(candidate)
      setWarnings(result.warnings)
    } catch (failure) {
      setError(message(failure))
    } finally {
      setAnalyzing(false)
    }
  }

  return <Modal title="更换下载链接" onClose={onClose} closeDisabled={analyzing}>
    <p className="detail-name">{task.item.title}</p>
    <p className="detail-text">新链接会沿用原任务的下载设置和批次位置。确认保存后重新排队。</p>
    <form onSubmit={event => void analyze(event)}>
      <label className="batch-field">新链接
        <input type="text" inputMode="url" value={link} data-autofocus autoComplete="off" spellCheck={false}
          placeholder="粘贴单条视频或音频链接" disabled={analyzing} onChange={event => {
            setLink(event.currentTarget.value)
            setItem(null)
            setError('')
            setWarnings([])
            setRetryAt(undefined)
          }} />
      </label>
      {error && <p className="dialog-error" role="alert">{error}</p>}
      {waiting && <p className="field-hint" role="status"><RetryTime until={retryAt} /></p>}
      {item && <div className="replacement-media" aria-label="新链接媒体">
        <strong>{item.title}</strong>
        <div className="preview-source"><Platform source={item.source} />
          {item.duration !== null && <span>{formatDuration(item.duration)}</span>}
        </div>
        {warnings.length > 0 && <ul>{warnings.map((warning, index) => <li key={index}>{warning}</li>)}</ul>}
      </div>}
      <div className="dialog-actions">
        <button className="secondary-button" type="button" disabled={analyzing} onClick={onClose}>取消</button>
        {item ? <button className="primary-button" type="button" onClick={() => onChoose(item)}>
          <Icon name="settings" tiny />核对下载选项
        </button> : <button className="primary-button" type="submit" disabled={!link.trim() || analyzing || waiting}>
          <Icon name={analyzing ? 'clock' : 'arrow'} tiny />{analyzing ? '正在解析…' : '解析新链接'}
        </button>}
      </div>
    </form>
  </Modal>
}
