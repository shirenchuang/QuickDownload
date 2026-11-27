import { useState } from 'react'
import { api, message } from './api'
import type { SavedCommentFilter, SavedCommentPage } from './api'
import { Icon } from './ui'

const initialFilter: SavedCommentFilter = { query: '', kind: 'all' }
const formatCount = new Intl.NumberFormat('zh-CN')
const formatDate = new Intl.DateTimeFormat('zh-CN', { dateStyle: 'medium', timeStyle: 'short' })

export function SavedComments({ taskId, name, locked, onBusyChange }: {
  taskId: string
  name: string
  locked: boolean
  onBusyChange: (busy: boolean) => void
}) {
  const [draft, setDraft] = useState(initialFilter)
  const [current, setCurrent] = useState<{ filter: SavedCommentFilter; data: SavedCommentPage }>()
  const [requested, setRequested] = useState(false)
  const [loading, setLoading] = useState(false)
  const [exporting, setExporting] = useState(false)
  const [error, setError] = useState('')
  const [saved, setSaved] = useState<number>()
  const data = current?.data
  const pages = data ? Math.ceil(data.matched / data.pageSize) : 0
  const first = data ? (data.page - 1) * data.pageSize + 1 : 0
  const last = data ? first + data.rows.length - 1 : 0
  const range = first === last ? formatCount.format(first) : `${formatCount.format(first)}–${formatCount.format(last)}`
  const disabled = loading || exporting || locked

  async function load(filter: SavedCommentFilter, page: number) {
    if (disabled) return
    setRequested(true)
    setLoading(true)
    setError('')
    setSaved(undefined)
    try {
      const result = await api.readSavedComments(taskId, name, filter, page)
      const lastPage = Math.max(1, Math.ceil(result.matched / result.pageSize))
      const valid = result.page > lastPage ? await api.readSavedComments(taskId, name, filter, lastPage) : result
      setCurrent({ filter, data: valid })
    } catch (failure) {
      setError(message(failure))
    } finally {
      setLoading(false)
    }
  }

  async function exportCsv() {
    if (disabled || !current?.data.matched) return
    setError('')
    setSaved(undefined)
    setExporting(true)
    onBusyChange(true)
    try {
      const count = await api.exportSavedComments(taskId, name, current.filter)
      if (count !== null) setSaved(count)
    } catch (failure) {
      setError(message(failure))
    } finally {
      setExporting(false)
      onBusyChange(false)
    }
  }

  return <details className="saved-comments" onToggle={event => {
    if (event.currentTarget.open && !requested) void load(initialFilter, 1)
  }}>
    <summary onClick={event => { if (exporting) event.preventDefault() }}>
      <Icon name="list" tiny />已保存评论{data?.total ? <small>{formatCount.format(data.total)}</small> : null}
    </summary>
    <form className="saved-comment-form" onSubmit={event => {
      event.preventDefault()
      void load({ ...draft, query: draft.query.trim() }, 1)
    }}>
      <input type="search" aria-label="评论关键词" placeholder="搜索正文或作者" maxLength={120}
        value={draft.query} disabled={disabled} onChange={event => setDraft({ ...draft, query: event.currentTarget.value })} />
      <select aria-label="评论类型" disabled={disabled} value={draft.kind}
        onChange={event => setDraft({ ...draft, kind: event.currentTarget.value as SavedCommentFilter['kind'] })}>
        <option value="all">全部评论</option><option value="top">主评论</option><option value="reply">回复</option>
      </select>
      <button type="submit" className="secondary-button" disabled={disabled}><Icon name="search" tiny />搜索</button>
    </form>
    {loading && <p className="field-hint" role="status">正在读取已保存评论…</p>}
    {data && !loading && <p className="field-hint" role="status">
      {data.total === 0 ? '文件中没有已保存的评论。下载时可启用「在 JSON 中保存评论」。' :
        data.matched === 0 ? '没有符合当前筛选的评论。' :
        `显示第 ${range} 条，共 ${formatCount.format(data.matched)} 条`}
    </p>}
    {current && data && data.rows.length > 0 && <ol className="saved-comment-list" role="list" aria-label="评论结果"
      key={`${data.page}:${current.filter.kind}:${current.filter.query}`} aria-busy={loading}>
      {data.rows.map((comment, index) => <li key={`${data.page}:${index}:${comment.id ?? ''}`}>
        <div className="saved-comment-meta">
          <strong>{comment.author ?? '作者未知'}</strong>
          {comment.publishedAt && <time dateTime={comment.publishedAt}>{formatDate.format(new Date(comment.publishedAt))}</time>}
          {comment.parentId && <span>回复</span>}
          {comment.pinned && <span className="saved-comment-pinned">置顶</span>}
          {comment.likes !== null && <span>{formatCount.format(comment.likes)} 赞</span>}
        </div>
        <p>{comment.text}</p>
        {comment.truncated && <small>导出可查看完整正文</small>}
      </li>)}
    </ol>}
    {current && data && data.matched > 0 && <div className="saved-comment-actions">
      {pages > 1 && <div className="saved-comment-pagination">
        <button type="button" className="secondary-button" disabled={disabled || data.page <= 1}
          onClick={() => void load(current.filter, data.page - 1)}>上一页</button>
        <span>{data.page} / {pages}</span>
        <button type="button" className="secondary-button" disabled={disabled || data.page >= pages}
          onClick={() => void load(current.filter, data.page + 1)}>下一页</button>
      </div>}
      <button className="secondary-button" type="button" disabled={disabled} onClick={() => void exportCsv()}>
        <Icon name="tray" tiny />{exporting ? '正在导出…' : '导出当前结果 CSV'}
      </button>
    </div>}
    {saved !== undefined && <p className="field-hint" role="status">已导出 {formatCount.format(saved)} 条评论。</p>}
    {error && <p className="dialog-error" role="alert">{error}</p>}
  </details>
}
