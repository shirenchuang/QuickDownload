import { useEffect, useRef, useState } from 'react'
import { api, batchLinkLimit, message } from './api'
import type { ExternalLink, InboxImportReceipt } from './api'
import { inboxDraftKey } from './download-draft'
import type { InboxDraftTarget } from './download-draft'
import { RetryTime, useRetryClock } from './RetryTime'
import { displaySchedule } from './SchedulePicker'
import { TaskPages } from './TaskPages'
import { Icon, Modal } from './ui'
import './external-inbox.css'

type InboxScope = 'pending' | 'failed' | 'draft' | 'all'

export default function ExternalLinkDialog({ initial, disabled, switchingDraft, draftError, draftTargets, onClose, onRemove, onImported, onAnalyze, onResumeDraft }: {
  initial: ExternalLink[]
  disabled: boolean
  switchingDraft: boolean
  draftError: string
  draftTargets: ReadonlyMap<string, InboxDraftTarget>
  onClose: () => void
  onRemove: (ids: number[]) => Promise<void>
  onImported: () => Promise<void>
  onAnalyze: (links: ExternalLink[]) => void
  onResumeDraft: (target: InboxDraftTarget) => void
}) {
  const [links, setLinks] = useState(initial)
  const [requestedPage, setPage] = useState(0)
  const [query, setQuery] = useState('')
  const [scopeChoice, setScope] = useState<InboxScope>()
  const [checked, setChecked] = useState(() => new Set(initial.map(link => link.id)))
  const [working, setWorking] = useState<'refresh' | 'remove' | 'import' | 'export'>()
  const busy = Boolean(working) || switchingDraft
  const [receipt, setReceipt] = useState<InboxImportReceipt>()
  const [error, setError] = useState('')
  const [notice, setNotice] = useState('')
  const [confirmation, setConfirmation] = useState<{ selected: ExternalLink[]; matching: ExternalLink[] }>()
  const [wholeResult, setWholeResult] = useState(false)
  const confirmHeading = useRef<HTMLHeadingElement>(null)
  const removeButton = useRef<HTMLButtonElement>(null)
  const dialogStart = useRef<HTMLElement>(null)
  const returnFocus = useRef(false)
  useEffect(() => {
    if (confirmation) confirmHeading.current?.focus()
    else if (returnFocus.current) {
      returnFocus.current = false
      const button = removeButton.current
      if (button?.disabled) dialogStart.current?.focus()
      else button?.focus()
    }
  }, [confirmation])
  const draftTarget = (link: ExternalLink) => draftTargets.get(inboxDraftKey(link.id, link.url))
  const stateOf = (link: ExternalLink) => draftTarget(link) !== undefined ? 'draft' : link.analysisFailed ? 'failed' : 'pending'
  const counts = { pending: 0, failed: 0, draft: 0 }
  for (const link of links) counts[stateOf(link)]++
  const scope = scopeChoice ?? (counts.pending > 0 && counts.pending < links.length ? 'pending' : 'all')
  const matched = filterLinks(links, query, scope, stateOf)
  const last = lastPage(matched)
  const page = Math.min(requestedPage, last)
  const visible = pageLinks(matched, page)
  const selected = visible.filter(link => checked.has(link.id))
  const canSelectForAnalysis = visible.some(link => draftTarget(link) === undefined)
  const allChecked = selected.length > 0 && selected.length === visible.length
  const now = useRetryClock(links.map(link => link.retryAt))
  const selectedToAnalyze = selected.filter(link => draftTarget(link) === undefined)
  const readyToAnalyze = selectedToAnalyze.filter(link => (link.retryAt ?? 0) <= now)
  const waiting = selectedToAnalyze.length - readyToAnalyze.length
  const targets = wholeResult ? confirmation?.matching : confirmation?.selected

  function updateLinks(received: ExternalLink[], selectNew = false) {
    const known = new Set(links.map(link => link.id))
    setLinks(received)
    setPage(index => Math.min(index, lastPage(filterLinks(received, query, scope, stateOf))))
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
    setNotice('')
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
    setNotice('')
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

  async function exportList() {
    if (busy || !matched.length) return
    setWorking('export')
    setError('')
    setNotice('')
    try {
      const count = await api.exportExternalLinks(matched.map(link => link.id))
      if (count !== null) setNotice(`已导出 ${count} 条链接，可从「导入链接清单」重新打开。`)
    } catch (failure) {
      setError(message(failure))
    } finally {
      setWorking(undefined)
    }
  }

  function cancelRemoval() {
    returnFocus.current = true
    setConfirmation(undefined)
    setError('')
  }

  async function remove() {
    if (!targets?.length || busy || disabled) return
    setWorking('remove')
    setError('')
    const ids = new Set(targets.map(link => link.id))
    try {
      await onRemove([...ids])
      updateLinks(links.filter(link => !ids.has(link.id)))
      setNotice('所选链接已从收件箱移除。')
      cancelRemoval()
    } catch (failure) {
      setError(message(failure))
    } finally {
      setWorking(undefined)
    }
  }

  if (confirmation && targets) return <Modal title="链接收件箱" onClose={cancelRemoval} closeDisabled={busy}>
    <h3 className="external-inbox-confirm-heading" tabIndex={-1} ref={confirmHeading}>确认移除链接</h3>
    {confirmation.matching.length > visible.length && <fieldset className="external-inbox-remove-scope" disabled={busy}>
      <legend>移除范围</legend>
      <label className="checkline"><input type="radio" name="inbox-removal-scope" checked={!wholeResult}
        onChange={() => { setWholeResult(false); setError('') }} />本页所选 {confirmation.selected.length} 条</label>
      <label className="checkline"><input type="radio" name="inbox-removal-scope" checked={wholeResult}
        onChange={() => { setWholeResult(true); setError('') }} />
        {query.trim() || scope !== 'all' ? '全部匹配' : '整个收件箱'} {confirmation.matching.length} 条（含其他页）
      </label>
    </fieldset>}
    <TaskPages key={String(wholeResult)} tasks={targets} listTag="ol" label="将移除的链接"
      listClassName="external-inbox-list external-inbox-remove-list" empty={null}
      renderTask={link => <li key={link.id}>
        {link.title && <strong dir="auto">{link.title}</strong>}
        <span dir="ltr" className={link.title ? 'external-inbox-source' : undefined}>{link.url}</span>
      </li>} />
    {error && <p className="dialog-error" role="alert">{error}</p>}
    <div className="dialog-actions">
      <button type="button" className="secondary-button" disabled={busy} onClick={cancelRemoval}>返回收件箱</button>
      <button type="button" className="primary-button" disabled={disabled || busy} onClick={() => void remove()}>
        {working === 'remove' ? '正在移除…' : `移除 ${targets.length} 条链接`}
      </button>
    </div>
  </Modal>

  return <Modal title="链接收件箱" onClose={onClose} closeDisabled={busy}>
    <div className="external-inbox-import">
      <button type="button" className="secondary-button" data-autofocus={links.length === 0 || undefined} disabled={busy}
        ref={element => { if (!links.length) dialogStart.current = element }}
        onClick={() => void importFile()}><Icon name="folder" tiny />{working === 'import' ? '正在导入…' : '导入链接清单'}</button>
      {links.length > 0 && <button type="button" className="secondary-button" disabled={busy || !matched.length}
        onClick={() => void exportList()}>
        {working === 'export' ? '正在导出…' : query.trim() || scope !== 'all' ?
          `导出 ${matched.length} 条匹配链接` : `导出 ${matched.length} 条链接`}
      </button>}
      <button type="button" className="secondary-button" disabled={busy}
        onClick={() => void reload()}><Icon name="retry" tiny />{working === 'refresh' ? '正在刷新…' : '刷新'}</button>
    </div>
    {receipt && <p className="external-inbox-receipt" role="status">
      <strong title={receipt.fileName}>{receipt.fileName}</strong>
      <span>新增 {receipt.added} 条{receipt.duplicates > 0 && ` · 重复 ${receipt.duplicates} 条`}
        {receipt.updatedTitles > 0 && ` · 补充 ${receipt.updatedTitles} 个标题`}{receipt.skipped > 0 && ` · 跳过 ${receipt.skipped} 项`}</span>
    </p>}
    {notice && <p className="detail-text" role="status">{notice}</p>}
    {links.length > 0 && <>
      <p className="detail-text">勾选本页要解析的链接。{counts.draft > 0 ? '已有草稿可以直接继续。' : '加入队列后，已处理的链接会从收件箱移除。'}</p>
      <div className="external-inbox-search">
        <Icon name="search" tiny />
        <input type="search" placeholder="搜索作品标题或链接" aria-label="搜索作品标题或链接" data-autofocus
          ref={element => { if (links.length) dialogStart.current = element }}
          value={query} disabled={busy} onChange={event => { setQuery(event.target.value); setPage(0) }} />
        {(counts.failed > 0 || counts.draft > 0 || scope !== 'all') && <label className="external-inbox-scope">链接状态
          <select value={scope} disabled={busy} onChange={event => {
            setScope(event.target.value as InboxScope)
            setPage(0)
          }}>
            <option value="pending">待解析 · {counts.pending}</option>
            <option value="failed">待重试 · {counts.failed}</option>
            {(counts.draft > 0 || scope === 'draft') && <option value="draft">已有草稿 · {counts.draft}</option>}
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
        {visible.map(link => {
          const draft = draftTarget(link)
          return <li key={link.id}>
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
                {draft === undefined && link.analysisFailed && <small className="external-inbox-failure">
                  {link.retryAt !== undefined && link.retryAt > now ?
                    <RetryTime until={link.retryAt} /> : '解析失败 · 可重试'}
                </small>}
                <small>收到于 {displaySchedule(link.receivedAt)}</small>
              </span>
            </label>
            {draft !== undefined && <button type="button" className="secondary-button external-inbox-continue"
              disabled={disabled || busy} aria-label={`继续草稿 · ${link.title || link.url}`} onClick={() => onResumeDraft(draft)}>
              继续草稿
            </button>}
          </li>
        })}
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
      <button type="button" className="secondary-button" ref={removeButton} disabled={disabled || busy || selected.length === 0}
        onClick={() => {
          setNotice('')
          setError('')
          setWholeResult(false)
          setConfirmation({ selected, matching: matched })
        }}>移除所选</button>
      <button type="button" className="secondary-button" disabled={busy} onClick={onClose}>关闭</button>
      {canSelectForAnalysis && <button type="button" className="primary-button" disabled={disabled || busy || readyToAnalyze.length === 0}
        onClick={() => onAnalyze(readyToAnalyze)}>
        {switchingDraft ? '正在暂存草稿…' : waiting && !readyToAnalyze.length ?
          '等待限流结束' : `解析 ${readyToAnalyze.length} 条链接`}
      </button>}
    </div>
  </Modal>
}

function filterLinks(links: ExternalLink[], query: string, scope: InboxScope, stateOf: (link: ExternalLink) => InboxScope) {
  const search = query.trim().normalize('NFKC').toLocaleLowerCase()
  return links.filter(link => (scope === 'all' || scope === stateOf(link)) &&
    (!search || [link.title, link.url].some(value => value?.normalize('NFKC').toLocaleLowerCase().includes(search))))
}

function pageLinks(links: ExternalLink[], page: number) {
  return links.slice(page * batchLinkLimit, (page + 1) * batchLinkLimit)
}

function lastPage(links: ExternalLink[]) {
  return Math.max(0, Math.ceil(links.length / batchLinkLimit) - 1)
}
