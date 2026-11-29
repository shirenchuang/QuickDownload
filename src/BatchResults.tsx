import { lazy, Suspense, useMemo, useState } from 'react'
import { api, message } from './api'
import type { DownloadBatch, GuidedRetryRequest, GuidedRetryResult, QueueSelectionResult, Task } from './api'
import { batchPauseReason } from './Queue'
import { displaySchedule } from './SchedulePicker'
import { RetryTime, useRetryClock } from './RetryTime'
import { TaskPages } from './TaskPages'
import { Icon, Modal, Platform } from './ui'
import './batch-media.css'
import './batch-results.css'

type ResultRow = {
  id: string
  batch: DownloadBatch
  counts: Partial<Record<Task['status'], number>>
  remaining: number
  lastSeen: number
}

const categories = [
  ['done', '完成'], ['failed', '失败'], ['limited', '待确认大小'],
  ['downloading', '下载中'], ['processing', '处理中'], ['waiting', '待下载'], ['paused', '已暂停'],
  ['archived', '归档跳过'], ['filtered', '筛选跳过'],
] as const
const HistoryDelivery = lazy(() => import('./HistoryDelivery'))
const BatchRetryDialog = lazy(() => import('./BatchRetryDialog'))

type BatchTaskFilter = Task['status'] | 'all' | 'networkFailure' | 'siteLimit'
type RetryKind = 'retryNetwork' | 'retrySiteOnce'
type RetryTasks = (ids: string[], action: { kind: RetryKind }) => Promise<QueueSelectionResult>

function retryableNetworkFailure(task: Task) {
  return task.status === 'failed' && task.networkRetryAvailable === true
}

function retryableSiteLimit(task: Task) {
  return task.status === 'failed' && task.siteLimitRetryAvailable === true
}

function BatchTaskDetails({ batchId, batch, tasks, initialStatus, onOpenTask, onRetryTasks, onApplyGuidedRetries, onBack, onClose }: {
  batchId: string
  batch?: DownloadBatch
  tasks: Task[]
  initialStatus?: Task['status']
  onOpenTask: (id: string) => void
  onRetryTasks: RetryTasks
  onApplyGuidedRetries: (requests: GuidedRetryRequest[]) => Promise<GuidedRetryResult>
  onBack: () => void
  onClose: () => void
}) {
  const [filter, setFilter] = useState<BatchTaskFilter>(initialStatus ?? 'all')
  const [query, setQuery] = useState('')
  const [retrying, setRetrying] = useState<RetryKind>()
  const [retryResult, setRetryResult] = useState<QueueSelectionResult & { kind: RetryKind }>()
  const [retryError, setRetryError] = useState('')
  const [repairIds, setRepairIds] = useState<string[]>()
  const [delivery, setDelivery] = useState<Task[]>()
  const [exporting, setExporting] = useState(false)
  const [exported, setExported] = useState<number>()
  const [exportError, setExportError] = useState('')
  const term = query.trim().toLocaleLowerCase()
  const counts = new Map<Task['status'], number>()
  for (const task of tasks) counts.set(task.status, (counts.get(task.status) ?? 0) + 1)
  const networkFailures = tasks.filter(retryableNetworkFailure).length
  const siteLimits = tasks.filter(retryableSiteLimit)
  const now = useRetryClock(siteLimits.map(task => task.rateLimitedUntil ?? undefined))
  const visible = tasks.filter(task => (filter === 'all' || filter === task.status ||
    (filter === 'networkFailure' && retryableNetworkFailure(task)) || (filter === 'siteLimit' && retryableSiteLimit(task))) &&
    [task.item.title, task.item.source, task.item.author ?? ''].some(value => value.toLocaleLowerCase().includes(term)))
  const networkTargets = visible.filter(retryableNetworkFailure)
  const limitedTargets = visible.filter(retryableSiteLimit)
  const repairTargets = visible.filter(task => task.status === 'failed' && !task.batchMerge && !retryableNetworkFailure(task) && !retryableSiteLimit(task))
  const finished = visible.filter(task => task.status === 'done').length
  const paused = batch && batchPauseReason(batch)
  const busy = Boolean(retrying) || exporting

  async function exportVisible() {
    if (busy || !visible.length) return
    setExporting(true)
    setExported(undefined)
    setExportError('')
    try {
      const count = await api.exportBatchResult(batchId, visible.map(task => task.id))
      if (count !== null) setExported(count)
    } catch (failure) {
      setExportError(message(failure))
    } finally {
      setExporting(false)
    }
  }

  async function retry(kind: RetryKind, targets: Task[]) {
    if (busy || !targets.length) return
    setRetrying(kind)
    setRetryResult(undefined)
    setRetryError('')
    try {
      const result = await onRetryTasks(targets.map(task => task.id), { kind })
      setRetryResult({ ...result, kind })
    } catch (failure) {
      setRetryError(message(failure))
    } finally {
      setRetrying(undefined)
    }
  }

  return <><Modal title="批次任务" className="batch-media-dialog batch-results-dialog" onClose={onClose} closeDisabled={busy}>
    <div className="batch-media-body">
      <p className="detail-name">{batch?.title ?? '下载批次'}</p>
      <div className="batch-task-filters">
        <label className="batch-results-search">
          <Icon name="search" tiny />
          <input aria-label="搜索本批任务" placeholder="搜索标题、来源或作者" value={query} data-autofocus disabled={busy}
            onChange={event => setQuery(event.currentTarget.value)} />
        </label>
        <label>任务状态 <select value={filter} disabled={busy} onChange={event => setFilter(event.currentTarget.value as BatchTaskFilter)}>
          <option value="all">全部 · {tasks.length}</option>
          {(networkFailures > 0 || filter === 'networkFailure') && <option value="networkFailure">临时网络失败 · {networkFailures}</option>}
          {(siteLimits.length > 0 || filter === 'siteLimit') && <option value="siteLimit">站点限流 · {siteLimits.length}</option>}
          {categories.filter(([key]) => counts.has(key) || key === filter).map(([key, label]) =>
            <option key={key} value={key}>{label} · {counts.get(key) ?? 0}</option>)}
        </select></label>
      </div>
      <div className="batch-task-result-bar">
        <span className="field-hint" role="status">显示 {visible.length} / {tasks.length} 项</span>
        <div className="batch-result-actions">
          {finished > 0 && <button type="button" className="media-link-button" disabled={busy} aria-haspopup="dialog"
            onClick={() => setDelivery(visible)}>打包 {finished} 项成品</button>}
          <button type="button" className="media-link-button" disabled={busy || !visible.length} onClick={() => void exportVisible()}>
            {exporting ? '正在导出…' : `导出 ${visible.length} 项 CSV`}
          </button>
        </div>
      </div>
      {exported !== undefined && <p className="field-hint" role="status">已导出 {exported} 项任务。</p>}
      {exportError && <p className="dialog-error" role="alert">{exportError}</p>}
      <TaskPages key={JSON.stringify([filter, term])} tasks={visible} label="本批任务" listClassName="batch-results-list"
        empty="没有符合当前条件的任务。" renderTask={task => {
          const rateLimited = retryableSiteLimit(task)
          const label = rateLimited ? '站点限流' : categories.find(([key]) => task.status === key)?.[1]
          const until = task.rateLimitedUntil ?? 0
          const action = task.status === 'done' ? '查看成品文件' : '查看任务'
          const position = task.item.sourceIndex ?? task.item.playlistIndex
          const needsAttention = ['failed', 'limited', 'filtered'].includes(task.status)
          return <article key={task.id} className="batch-result">
            <header className="batch-result-heading">
              <div><h3 title={task.item.title}>{task.item.title}</h3>
                <span><Platform source={task.item.source} />{position ? ` · 选集 ${position}` : ''}</span></div>
              <span className="task-badge" data-color={task.status === 'done' ? 'green' : needsAttention ? 'amber' : 'neutral'}>{label}</span>
            </header>
            {task.error && (needsAttention || task.status === 'archived') && <p className="batch-task-error">{task.error}</p>}
            {rateLimited && <p className="batch-task-error">{until > now ? <RetryTime until={until} /> : '限流等待已结束'}</p>}
            <button type="button" className="media-link-button batch-task-open" aria-label={action + ' ' + task.item.title} disabled={busy}
              onClick={() => onOpenTask(task.id)}>{action}</button>
          </article>
        }} />
    </div>
    {retryResult && <p className="field-hint batch-task-feedback" role="status">
      {retryResult.applied ? retryResult.kind === 'retrySiteOnce' ?
        `已安排 ${retryResult.applied} 项限流重试，各网站等待结束后尝试一次。` : `已重新排队 ${retryResult.applied} 项。` : '没有任务重新排队。'}
      {retryResult.skipped > 0 && `${retryResult.skipped} 项状态已变化。`}
      {retryResult.applied > 0 && paused && '本批仍暂停，可从队列继续。'}
    </p>}
    {retryError && <p className="dialog-error batch-task-feedback" role="alert">{retryError}</p>}
    <div className="dialog-actions batch-task-actions">
      <button type="button" className="secondary-button" disabled={busy} onClick={onBack}>返回批次列表</button>
      {repairTargets.length > 0 && <button type="button" className="secondary-button" disabled={busy} aria-haspopup="dialog"
        onClick={() => setRepairIds(repairTargets.map(task => task.id))}><Icon name="settings" tiny />
        核对修复 {repairTargets.length} 项</button>}
      {(networkTargets.length > 0 || retrying === 'retryNetwork') && <button type="button"
        className={limitedTargets.length ? 'secondary-button' : 'primary-button'} disabled={busy}
        onClick={() => void retry('retryNetwork', networkTargets)}><Icon name="retry" tiny />
        {retrying === 'retryNetwork' ? '正在重新排队…' : `重试 ${networkTargets.length} 项网络失败`}</button>}
      {(limitedTargets.length > 0 || retrying === 'retrySiteOnce') && <button type="button" className="primary-button" disabled={busy}
        onClick={() => void retry('retrySiteOnce', limitedTargets)}><Icon name="clock" tiny />
        {retrying === 'retrySiteOnce' ? '正在安排重试…' : `安排 ${limitedTargets.length} 项限流重试`}</button>}
    </div>
  </Modal>
  {repairIds && <Suspense fallback={<p className="sr-only" role="status">正在打开批量修复…</p>}>
    <BatchRetryDialog ids={repairIds} onApply={onApplyGuidedRetries} onClose={() => setRepairIds(undefined)}
      taskLinks={{ ids: new Set(tasks.map(task => task.id)), open: onOpenTask }} />
  </Suspense>}
  {delivery && <Suspense fallback={<p className="sr-only" role="status">正在打开批次打包…</p>}>
    <HistoryDelivery tasks={delivery.filter(task => task.status === 'done')}
      batch={{ id: batchId, title: batch?.title ?? '下载批次', total: delivery.length, taskIds: delivery.map(task => task.id) }}
      onClose={() => setDelivery(undefined)} />
  </Suspense>}
  </>
}

export default function BatchResults({ tasks, batches, onOpen, onOpenTask, onRetryTasks, onApplyGuidedRetries, onClose }: {
  tasks: Task[]
  batches?: Record<string, DownloadBatch>
  onOpen: (id: string, target: 'queue' | 'attention' | 'history') => void
  onOpenTask: (id: string) => void
  onRetryTasks: RetryTasks
  onApplyGuidedRetries: (requests: GuidedRetryRequest[]) => Promise<GuidedRetryResult>
  onClose: () => void
}) {
  const [query, setQuery] = useState('')
  const [exporting, setExporting] = useState<string>()
  const [status, setStatus] = useState('')
  const [error, setError] = useState('')
  const [details, setDetails] = useState<{ id: string; status?: Task['status'] }>()
  const [delivery, setDelivery] = useState<{ batch: { id: string; title: string; total: number }; tasks: Task[] }>()
  const results = useMemo(() => {
    const byId = new Map<string, ResultRow>()
    for (const task of tasks) {
      if (!task.batchId) continue
      const batch = batches?.[task.batchId]
      if (!batch) continue
      let row = byId.get(task.batchId)
      if (!row) {
        row = { id: task.batchId, batch, counts: {}, remaining: 0, lastSeen: 0 }
        byId.set(task.batchId, row)
      }
      row.counts[task.status] = (row.counts[task.status] ?? 0) + 1
      row.lastSeen = Math.max(row.lastSeen, task.completedAt ?? 0)
      row.remaining += 1
    }
    return [...byId.values()].reverse().sort((a, b) =>
      (b.batch.submission?.at ?? b.lastSeen) - (a.batch.submission?.at ?? a.lastSeen))
  }, [tasks, batches])
  const term = query.trim().toLocaleLowerCase()
  const visible = results.filter(result => result.batch.title.toLocaleLowerCase().includes(term))

  async function save(result: ResultRow) {
    if (exporting) return
    setExporting(result.id)
    setError('')
    setStatus('')
    try {
      const count = await api.exportBatchResult(result.id)
      if (count !== null) setStatus(`已导出「${result.batch.title}」的 ${count} 项结果。`)
    } catch (failure) {
      setError(message(failure))
    } finally {
      setExporting(undefined)
    }
  }

  if (delivery) return <Suspense fallback={<p className="sr-only" role="status">正在打开批次打包…</p>}>
    <HistoryDelivery {...delivery} onClose={() => setDelivery(undefined)} />
  </Suspense>

  if (details) return <BatchTaskDetails key={details.id} batchId={details.id} batch={batches?.[details.id]}
    tasks={tasks.filter(task => task.batchId === details.id)} initialStatus={details.status} onOpenTask={onOpenTask}
    onRetryTasks={onRetryTasks} onApplyGuidedRetries={onApplyGuidedRetries}
    onBack={() => setDetails(undefined)} onClose={onClose} />

  return <Modal title="批次结果" className="batch-media-dialog batch-results-dialog" onClose={onClose} closeDisabled={Boolean(exporting)}>
    <div className="batch-media-body">
      {results.length > 0 && <label className="batch-results-search">
        <Icon name="search" tiny />
        <input aria-label="搜索批次" placeholder="搜索批次" value={query} data-autofocus disabled={Boolean(exporting)}
          onChange={event => setQuery(event.currentTarget.value)} />
        <span>{visible.length} 个批次</span>
      </label>}
      <TaskPages key={term} tasks={visible} label="下载批次" listClassName="batch-results-list"
        empty={results.length ? '没有找到符合搜索的批次。' : '批量加入的下载会显示在这里。'} renderTask={row => {
          const { counts, batch, id } = row
          const finished = counts.done ?? 0
          const attention = (counts.failed ?? 0) + (counts.limited ?? 0) + (counts.filtered ?? 0)
          const active = (counts.downloading ?? 0) + (counts.processing ?? 0)
          const waiting = active + (counts.waiting ?? 0) + (counts.paused ?? 0) + (counts.limited ?? 0)
          const submission = batch.submission
          const removed = Math.max(0, (submission?.queued ?? row.remaining) - row.remaining)
          return <article className="batch-result" key={id}>
            <header className="batch-result-heading">
              <div><h3 title={batch.title}>{batch.title}</h3>
                <span>{submission ? displaySchedule(submission.at) : ''}{submission ? ' · ' : ''}{row.remaining} 项任务</span></div>
              <span className="task-badge" data-color={active ? 'green' : attention ? 'amber' : 'neutral'}>
                {active ? '进行中' : attention || waiting ? '有待处理任务' : '本批已结束'}
              </span>
            </header>
            <div className="batch-result-counts" role="group" aria-label="本批任务状态">
              {categories.filter(([key]) => counts[key]).map(([key, label]) =>
                <button type="button" key={key} data-kind={key} disabled={Boolean(exporting)}
                  aria-label={`查看${label}的 ${counts[key]} 项`} onClick={() => setDetails({ id, status: key })}>
                  <span>{label}</span><strong>{counts[key]}</strong>
                </button>)}
            </div>
            {submission && (submission.skipped > 0 || submission.reused > 0 || removed > 0) && <p className="field-hint batch-result-extra">
              {[submission.skipped > 0 && `入队前略过 ${submission.skipped} 项`, submission.reused > 0 && `复用 ${submission.reused} 项`,
                removed > 0 && `已移出 ${removed} 项`].filter(Boolean).join(' · ')}
            </p>}
            <div className="batch-result-actions">
              <button className="secondary-button" type="button" disabled={Boolean(exporting)} aria-label={'查看任务明细 ' + batch.title}
                onClick={() => setDetails({ id })}><Icon name="list" tiny />任务明细</button>
              {finished > 0 && <button className="secondary-button" type="button" disabled={Boolean(exporting)}
                onClick={() => onOpen(id, 'history')}><Icon name="folder" tiny />查看成品</button>}
              {finished > 0 && <button className="secondary-button" type="button" aria-haspopup="dialog" disabled={Boolean(exporting)}
                onClick={() => setDelivery({ batch: { id, title: batch.title, total: row.remaining },
                  tasks: tasks.filter(task => task.batchId === id && task.status === 'done') })}><Icon name="pack" tiny />打包本批成品</button>}
              {attention > 0 && <button className="secondary-button" type="button" disabled={Boolean(exporting)}
                onClick={() => onOpen(id, 'attention')}><Icon name="alert" tiny />查看需处理</button>}
              {finished < row.remaining && <button className="media-link-button" type="button" disabled={Boolean(exporting)}
                onClick={() => onOpen(id, 'queue')}>查看队列</button>}
              <button className="media-link-button" type="button" disabled={Boolean(exporting)}
                onClick={() => void save(row)}>{exporting === id ? '正在导出…' : '导出 CSV'}</button>
            </div>
          </article>
        }} />
      {status && <p className="field-hint" role="status">{status}</p>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
    </div>
    <div className="dialog-actions"><button type="button" className="secondary-button" disabled={Boolean(exporting)} onClick={onClose}>完成</button></div>
  </Modal>
}
