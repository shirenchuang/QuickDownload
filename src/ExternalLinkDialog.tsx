import { useState } from 'react'
import { api, batchLinkLimit, message } from './api'
import type { ExternalLink, InboxImportReceipt } from './api'
import { RetryTime, useRetryClock } from './RetryTime'
import { displaySchedule } from './SchedulePicker'
import { Icon, Modal } from './ui'
import './external-inbox.css'

type InboxScope = 'pending' | 'failed' | 'all'

export default function ExternalLinkDialog({ initial, disabled, switchingDraft, draftError, onClose, onRemove, onImported, onAnalyze }: {
  initial: ExternalLink[]
  disabled: boolean
  switchingDraft: boolean
  draftError: string
  onClose: () => void
  onRemove: (ids: number[]) => Promise<void>
  onImported: () => Promise<void>
  onAnalyze: (links: ExternalLink[]) => void
}) {
  const [links, setLinks] = useState(initial)
  const [page, setPage] = useState(0)
  const [query, setQuery] = useState('')
  const [scope, setScope] = useState<InboxScope>(() =>
    initial.some(link => link.analysisFailed) && initial.some(link => !link.analysisFailed) ? 'pending' : 'all')
  const [checked, setChecked] = useState(() => new Set(initial.map(link => link.id)))
  const [working, setWorking] = useState<'refresh' | 'remove' | 'import'>()
  const busy = Boolean(working) || switchingDraft
  const [receipt, setReceipt] = useState<InboxImportReceipt>()
  const [error, setError] = useState('')
  const failedCount = links.filter(link => link.analysisFailed).length
  const matched = filterLinks(links, query, scope)
  const last = lastPage(matched)
  const visible = pageLinks(matched, page)
  const selected = visible.filter(link => checked.has(link.id))
  const allChecked = selected.length > 0 && selected.length === visible.length
  const now = useRetryClock(links.map(link => link.retryAt))
  const readyToAnalyze = selected.filter(link => (link.retryAt ?? 0) <= now)
  const waiting = selected.length - readyToAnalyze.length

  function updateLinks(received: ExternalLink[], selectNew = false) {
    const known = new Set(links.map(link => link.id))
    setLinks(received)
    setPage(index => Math.min(index, lastPage(filterLinks(received, query, scope))))
    setChecked(previous => new Set(received.filter(link => previous.has(link.id) ||
      (selectNew && !known.has(link.id))).map(link => link.id)))
  }

  function selectPage(include: boolean) {
    setChecked(previous => {
      const next = new Set(previous)
      for (const link of visible) {
        if (include) next.add(link.id)
        else next.delete(link.id)
      }
      return next
    })
  }

  async function reload() {
    setWorking('refresh')
    setError('')
    try {
      updateLinks(await api.getExternalLinks(), !links.length)
    } catch (failure) {
      setError(message(failure))
    } finally {
      setWorking(undefined)
    }
  }

  async function importFile() {
    setWorking('import')
    setError('')
    setReceipt(undefined)
    try {
      const imported = await api.importExternalLinks()
      if (!imported) return
      setReceipt(imported)
      await onImported()
      updateLinks(await api.getExternalLinks(), true)
    } catch (failure) {
      setError(message(failure))
    } finally {
      setWorking(undefined)
    }
  }

  async function remove() {
    if (!selected.length) return
    setWorking('remove')
    setError('')
    const ids = new Set(selected.map(link => link.id))
    try {
      await onRemove([...ids])
      updateLinks(links.filter(link => !ids.has(link.id)))
    } catch (failure) {
      setError(message(failure))
    } finally {
      setWorking(undefined)
    }
  }

  return <Modal title="链接收件箱" onClose={onClose} closeDisabled={busy}>
    <div className="external-inbox-import">
      <button type="button" className="secondary-button" data-autofocus={links.length === 0 || undefined} disabled={busy}
        onClick={() => void importFile()}><Icon name="folder" tiny />{working === 'import' ? '正在导入…' : '导入链接清单'}</button>
      <button type="button" className="secondary-button" disabled={busy}
        onClick={() => void reload()}><Icon name="retry" tiny />{working === 'refresh' ? '正在刷新…' : '刷新'}</button>
    </div>
    {receipt && <p className="external-inbox-receipt" role="status">
      <strong title={receipt.fileName}>{receipt.fileName}</strong>
      <span>新增 {receipt.added} 条{receipt.duplicates > 0 && ` · 重复 ${receipt.duplicates} 条`}
        {receipt.updatedTitles > 0 && ` · 补充 ${receipt.updatedTitles} 个标题`}{receipt.skipped > 0 && ` · 跳过 ${receipt.skipped} 项`}</span>
    </p>}
    {links.length > 0 && <>
      <p className="detail-text">勾选本页要解析的链接。加入队列后，已处理的链接会从收件箱移除。</p>
      <div className="external-inbox-search">
        <Icon name="search" tiny />
        <input type="search" placeholder="搜索作品标题或链接" aria-label="搜索作品标题或链接" data-autofocus
          value={query} disabled={busy} onChange={event => { setQuery(event.target.value); setPage(0) }} />
        {(failedCount > 0 || scope !== 'all') && <label className="external-inbox-scope">链接状态
          <select value={scope} disabled={busy} onChange={event => {
            setScope(event.target.value as InboxScope)
            setPage(0)
          }}>
            <option value="pending">待处理 · {links.length - failedCount}</option>
            <option value="failed">待重试 · {failedCount}</option>
            <option value="all">全部 · {links.length}</option>
          </select>
        </label>}
        {query.trim() && <span role="status">{matched.length} / {links.length} 条匹配</span>}
      </div>
    </>}
    {matched.length > 0 && <>
      <div className="external-inbox-toolbar">
        <label className="checkline">
          <input type="checkbox" checked={allChecked} disabled={busy}
            ref={input => { if (input) input.indeterminate = !allChecked && selected.length > 0 }}
            onChange={event => selectPage(event.target.checked)} />
          <span>{last || query.trim() ? '本页全选' : '全选'}</span>
        </label>
        <span role="status">已选 {selected.length} / {visible.length} 条</span>
      </div>
      <ul key={page + ':' + query} className="external-inbox-list" aria-label="待处理链接">
        {visible.map(link => <li key={link.id}>
          <label>
            <input type="checkbox" checked={checked.has(link.id)} aria-label={'勾选 ' + (link.title ? `${link.title} · ` : '') + link.url}
              disabled={busy} onChange={event => {
                const included = event.target.checked
                setChecked(previous => {
                  const next = new Set(previous)
                  if (included) next.add(link.id)
                  else next.delete(link.id)
                  return next
                })
              }} />
            <span>
              {link.title && <strong dir="auto">{link.title}</strong>}
              <span dir="ltr" className={link.title ? 'external-inbox-source' : undefined}>{link.url}</span>
              {link.analysisFailed && <small className="external-inbox-failure">
                {link.retryAt !== undefined && link.retryAt > now ?
                  <RetryTime until={link.retryAt} /> : '解析失败 · 可重试'}
              </small>}
              <small>收到于 {displaySchedule(link.receivedAt)}</small>
            </span>
          </label>
        </li>)}
      </ul>
      {last > 0 && <nav className="external-inbox-pages" aria-label="收件箱分页">
        <span role="status">第 {page * batchLinkLimit + 1}–{page * batchLinkLimit + visible.length} 条，共 {matched.length} 条</span>
        <button type="button" className="secondary-button" disabled={busy || page === 0}
          onClick={() => setPage(page - 1)}>上一页</button>
        <button type="button" className="secondary-button" disabled={busy || page === last}
          onClick={() => setPage(page + 1)}>下一页</button>
      </nav>}
    </>}
    {links.length === 0 && <p className="empty-list">暂无待处理链接。可以一次导入多个链接清单或来源快捷方式（.url、.webloc、.desktop）。</p>}
    {links.length > 0 && matched.length === 0 && <p className="empty-list">当前范围没有匹配的链接。</p>}
    {waiting > 0 && <p className="detail-text" role="status">{waiting} 条所选链接正在等待限流结束。</p>}
    {error && <p className="dialog-error" role="alert">{error}</p>}
    {draftError && <p className="dialog-error" role="alert">{draftError}</p>}
    <div className="dialog-actions external-inbox-actions">
      <button type="button" className="secondary-button" disabled={busy || selected.length === 0}
        onClick={() => void remove()}>{working === 'remove' ? '正在移除…' : '移除所选'}</button>
      <button type="button" className="secondary-button" disabled={busy} onClick={onClose}>关闭</button>
      <button type="button" className="primary-button" disabled={disabled || busy || readyToAnalyze.length === 0}
        onClick={() => onAnalyze(readyToAnalyze)}>
        {switchingDraft ? '正在暂存草稿…' : waiting && !readyToAnalyze.length ?
          '等待限流结束' : `解析 ${readyToAnalyze.length} 条链接`}
      </button>
    </div>
  </Modal>
}

function filterLinks(links: ExternalLink[], query: string, scope: InboxScope) {
  const search = query.trim().normalize('NFKC').toLocaleLowerCase()
  return links.filter(link => (scope === 'all' || (scope === 'failed') === Boolean(link.analysisFailed)) &&
    (!search || [link.title, link.url].some(value => value?.normalize('NFKC').toLocaleLowerCase().includes(search))))
}

function pageLinks(links: ExternalLink[], page: number) {
  return links.slice(page * batchLinkLimit, (page + 1) * batchLinkLimit)
}

function lastPage(links: ExternalLink[]) {
  return Math.max(0, Math.ceil(links.length / batchLinkLimit) - 1)
}
