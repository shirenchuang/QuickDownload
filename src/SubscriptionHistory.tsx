import { useEffect, useState } from 'react'
import { api, message } from './api'
import type { Subscription, SubscriptionPreviewRow, SubscriptionRun, Task } from './api'
import { displaySchedule } from './SchedulePicker'
import { scanReason, SubscriptionDecisions } from './SubscriptionPreview'
import { needsTaskAttention } from './task-origin'
import type { SubscriptionTaskView } from './task-origin'
import { Icon, Modal } from './ui'

const statusLabels: Record<SubscriptionRun['status'], string> = {
  complete: '完成',
  partial: '有扫描提示',
  failed: '检查失败',
  rateLimited: '站点限流',
}

export function SubscriptionHistory({ subscription, tasks, onOpenBatch, onClose, onEdit }: {
  subscription: Subscription
  tasks: Task[]
  onOpenBatch: (id: string, target: SubscriptionTaskView) => void
  onClose: () => void
  onEdit: () => void
}) {
  const [entries, setEntries] = useState<SubscriptionRun[]>([])
  const [selected, setSelected] = useState<number>()
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState('')
  const [revision, setRevision] = useState(0)
  const [details, setDetails] = useState<{ id: number; rows?: SubscriptionPreviewRow[]; error?: string }>()
  const run = entries.find(entry => entry.id === selected) ?? entries[0]
  const batchId = run?.batchId
  const currentBatch = batchId ? tasks.filter(task => task.batchId === batchId) : []

  useEffect(() => {
    let current = true
    void api.subscriptionRuns(subscription.id).then(
      result => { if (current) setEntries(result) },
      failure => { if (current) setError(message(failure)) },
    ).finally(() => { if (current) setLoading(false) })
    return () => { current = false }
  }, [subscription.id, revision])

  useEffect(() => {
    if (!run?.rowCount || loading) return
    let current = true
    const id = run.id
    void api.subscriptionRunRows(subscription.id, id).then(
      rows => { if (current) setDetails({ id, rows }) },
      failure => { if (current) setDetails({ id, error: message(failure) }) },
    )
    return () => { current = false }
  }, [subscription.id, run, loading])

  function refresh() {
    setLoading(true)
    setError('')
    setDetails(undefined)
    setRevision(previous => previous + 1)
  }

  return <Modal title="检查记录" className="batch-media-dialog subscription-preview subscription-history" onClose={onClose}>
    <div className="batch-media-body">
      <div className="subscription-preview-heading"><strong>{subscription.name}</strong>
        <button className="media-link-button" type="button" disabled={loading} onClick={refresh}><Icon name="retry" tiny />刷新记录</button>
      </div>
      {loading && <p className="field-hint" role="status">正在读取检查记录…</p>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
      {!loading && !error && !run && <p className="empty-list">本机还没有已记录的检查。下次实际检查完成后可在这里查看。</p>}
      {!loading && run && <>
        <label className="subscription-history-picker">检查时间
          <select value={run.id} onChange={event => {
            setDetails(undefined)
            setSelected(Number(event.currentTarget.value))
          }}>
            {entries.map(entry => <option key={entry.id} value={entry.id}>{displaySchedule(entry.checkedAt, true)} · {statusLabels[entry.status]}</option>)}
          </select>
        </label>
        <div className="subscription-preview-heading">
          <strong>{statusLabels[run.status]}</strong>
          <span>{scanReason(run.end ?? undefined)}</span>
        </div>
        <dl className="subscription-history-counts">
          {[
            ['已扫描', run.scanned], ['新增任务', run.added], ['关联已有', run.reused],
            ['排除', run.filtered], ['待直播或回放', run.waitingLive], ['互动量待达标', run.belowEngagement],
          ].map(([label, count]) => <div key={label}><dt>{label}</dt><dd>{count}</dd></div>)}
        </dl>
        {run.message && <p className="dialog-error">{run.message}</p>}
        {run.rateLimitedUntil !== null && <p className="field-hint">当时的最早可重试时间 {displaySchedule(run.rateLimitedUntil, true)}</p>}
        {currentBatch.length > 0 && batchId && <div className="subscription-history-actions" aria-label="本次新增任务">
          {currentBatch.some(task => task.status !== 'done') && <button className="secondary-button" type="button"
            onClick={() => onOpenBatch(batchId, 'queue')}>查看本次队列</button>}
          {currentBatch.some(needsTaskAttention) && <button className="secondary-button" type="button"
            onClick={() => onOpenBatch(batchId, 'attention')}>查看本次需处理</button>}
          {currentBatch.some(task => task.status === 'done') && <button className="secondary-button" type="button"
            onClick={() => onOpenBatch(batchId, 'history')}>查看本次成品</button>}
        </div>}
        {run.rowCount > 0 && (details?.id === run.id
          ? details.rows ? <SubscriptionDecisions key={run.id} rows={details.rows} recorded /> :
            <p className="dialog-error" role="alert">{details.error}</p>
          : <p className="field-hint" role="status">正在读取本次检查的条目…</p>)}
      </>}
    </div>
    <div className="dialog-actions">
      <button className="secondary-button" type="button" onClick={onClose}>关闭</button>
      <button className="secondary-button" type="button" onClick={onEdit}>编辑筛选规则</button>
    </div>
  </Modal>
}
