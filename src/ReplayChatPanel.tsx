import { useState } from 'react'
import { api, message } from './api'
import type { MediaItem, ReplayChatCursor, ReplayChatFilter, ReplayChatPage } from './api'
import { parseClipTime } from './clips'
import { formatClipTime } from './MediaDetails'
import { Icon } from './ui'

const messageLabels = { text: '', paidMessage: '付费留言', membership: '会员消息', sticker: '超级贴纸' } as const
const initialFilter: ReplayChatFilter = { query: '' }
const emptyDraft = { query: '', start: '', end: '' }
const formatCount = new Intl.NumberFormat('zh-CN')

function parseBound(input: string) {
  const value = input.trim()
  if (!value) return undefined
  const negative = value.startsWith('-') || value.startsWith('−')
  const time = parseClipTime(negative ? value.slice(1) : value)
  const millis = Math.round(time * 1000)
  return Number.isSafeInteger(millis) ? (negative ? -millis : millis) : NaN
}

function videoId(item: MediaItem) {
  const valid = (id: string | null | undefined) => id && /^[a-zA-Z0-9_-]{11}$/.test(id) ? id : undefined
  try {
    const url = new URL(item.url)
    const host = url.hostname.replace(/\.$/, '')
    if (url.port || url.username || url.password || !['http:', 'https:'].includes(url.protocol)) return
    if (host === 'youtu.be') return valid(url.pathname.split('/')[1])
    if (!['youtube.com', 'youtube-nocookie.com'].some(domain => host === domain || host.endsWith('.' + domain))) return
    return valid(item.mediaId) ?? (url.pathname === '/watch' ? valid(url.searchParams.get('v')) : undefined) ??
      valid(url.pathname.match(/^\/(?:live|embed|shorts)\/([^/]+)\/?$/)?.[1])
  } catch { return undefined }
}

export function ReplayChatPanel({ taskId, item, name, initialPage, locked, onBusyChange }: {
  taskId: string
  item: MediaItem
  name: string
  initialPage: ReplayChatPage
  locked: boolean
  onBusyChange: (busy: boolean) => void
}) {
  const [draft, setDraft] = useState(emptyDraft)
  const [current, setCurrent] = useState<{
    page: ReplayChatPage; filter: ReplayChatFilter; cursor: ReplayChatCursor | null; trail: (ReplayChatCursor | null)[]
  }>({ page: initialPage, filter: initialFilter, cursor: null, trail: [] })
  const [loading, setLoading] = useState(false)
  const [exporting, setExporting] = useState(false)
  const [saved, setSaved] = useState<number>()
  const [error, setError] = useState('')
  const { cursor, filter, page, trail } = current
  const disabled = loading || exporting || locked
  const sourceId = videoId(item)

  async function load(filter: ReplayChatFilter, cursor: ReplayChatCursor | null = null, trail: (ReplayChatCursor | null)[] = []) {
    if (disabled) return
    setLoading(true)
    setError('')
    setSaved(undefined)
    try {
      const page = await api.readReplayChat(taskId, name, filter, cursor)
      setCurrent({ page, filter, cursor, trail })
    } catch (failure) {
      setError(message(failure))
    } finally {
      setLoading(false)
    }
  }

  function search() {
    const startMillis = parseBound(draft.start)
    const endMillis = parseBound(draft.end)
    if (Number.isNaN(startMillis) || Number.isNaN(endMillis) ||
      (startMillis !== undefined && endMillis !== undefined && startMillis > endMillis)) {
      setError('请填写有效的回放时间，例如 1:30 或 00:15.250。结束时间须晚于或等于起始时间。')
      return
    }
    void load({ query: draft.query.trim(), startMillis, endMillis })
  }

  async function exportCsv() {
    if (disabled || page.rows.length === 0) return
    setError('')
    setSaved(undefined)
    setExporting(true)
    onBusyChange(true)
    try {
      const count = await api.exportReplayChat(taskId, name, filter)
      if (count !== null) setSaved(count)
    } catch (failure) {
      setError(message(failure))
    } finally {
      setExporting(false)
      onBusyChange(false)
    }
  }

  async function openAt(milliseconds: number) {
    if (!sourceId) return
    setError('')
    try {
      await api.openSourcePage(`https://www.youtube.com/watch?v=${sourceId}&t=${Math.floor(milliseconds / 1000)}`)
    } catch (failure) {
      setError(message(failure))
    }
  }

  const hasFilter = filter.query || filter.startMillis !== undefined || filter.endMillis !== undefined
  return <section className="replay-chat-panel" aria-label="聊天回放">
    <form className="saved-comment-form replay-chat-form" onSubmit={event => { event.preventDefault(); search() }}>
      <label>聊天关键词<input type="search" value={draft.query} placeholder="搜索正文或作者" maxLength={120}
        disabled={disabled} onChange={event => setDraft({ ...draft, query: event.currentTarget.value })} /></label>
      <div className="replay-chat-interval">
        <label>起始时间<input type="text" placeholder="如 0:30" maxLength={24}
          value={draft.start} disabled={disabled} onChange={event => setDraft({ ...draft, start: event.currentTarget.value })} /></label>
        <label>结束时间<input type="text" placeholder="如 2:00" maxLength={24}
          value={draft.end} disabled={disabled} onChange={event => setDraft({ ...draft, end: event.currentTarget.value })} /></label>
      </div>
      <div className="replay-chat-filter-actions">
        <button type="submit" className="secondary-button" disabled={disabled}><Icon name="search" tiny />搜索</button>
        {(draft.query || draft.start || draft.end || hasFilter) && <button type="button" className="media-link-button"
          disabled={disabled} onClick={() => { setDraft(emptyDraft); void load(initialFilter) }}>清除筛选</button>}
      </div>
    </form>
    <p className="field-hint" role="status">{loading ? '正在查找回放聊天…' : page.rows.length ? `本页 ${page.rows.length} 条消息` :
      hasFilter ? '没有符合当前筛选的聊天。' : '文件中没有可预览的聊天消息。'}</p>
    {page.rows.length > 0 && <ol className="saved-comment-list replay-chat-list" role="list" aria-label="聊天消息"
      aria-busy={loading} key={JSON.stringify([filter, cursor])}>
      {page.rows.map((row, index) => {
        const offset = row.offsetMillis
        const time = offset === null ? '时间未知' : (offset < 0 ? '−' : '') + formatClipTime(Math.abs(offset) / 1000)
        return <li key={index}>
          <div className="saved-comment-meta">
            {sourceId && offset !== null && offset >= 0
              ? <button type="button" className="media-link-button replay-chat-time" aria-label={`在 YouTube 播放 ${time}`}
                disabled={disabled} onClick={() => void openAt(offset)}><Icon name="play" tiny />{time}</button>
              : <span className="replay-chat-time">{time}</span>}
            <strong>{row.author ?? '作者未知'}</strong>
            {messageLabels[row.kind] && <span>{messageLabels[row.kind]}</span>}
            {row.amount && <span>{row.amount}</span>}
          </div>
          <p>{row.text}</p>
          {row.truncated && <small>导出可查看完整正文</small>}
        </li>
      })}
    </ol>}
    {page.rows.length > 0 && <div className="saved-comment-actions">
      {(trail.length > 0 || page.next) && <div className="saved-comment-pagination">
        <button type="button" className="secondary-button" disabled={disabled || !trail.length}
          onClick={() => void load(filter, trail.at(-1) ?? null, trail.slice(0, -1))}>上一页</button>
        <span>第 {trail.length + 1} 页</span>
        <button type="button" className="secondary-button" disabled={disabled || !page.next}
          onClick={() => void load(filter, page.next, [...trail, cursor])}>下一页</button>
      </div>}
      <button type="button" className="secondary-button" disabled={disabled} onClick={() => void exportCsv()}>
        <Icon name="tray" tiny />{exporting ? '正在导出…' : '导出当前结果 CSV'}
      </button>
    </div>}
    {saved !== undefined && <p className="field-hint" role="status">已导出 {formatCount.format(saved)} 条聊天消息。</p>}
    {error && <p className="dialog-error" role="alert">{error}</p>}
  </section>
}
