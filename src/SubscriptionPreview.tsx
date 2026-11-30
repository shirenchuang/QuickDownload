import { useEffect, useRef, useState } from 'react'
import { api, message, rateLimitedUntil } from './api'
import type { SubscriptionPreview as Preview, SubscriptionPreviewAction, SubscriptionPreviewRequest, SubscriptionPreviewRow, SubscriptionScanEnd } from './api'
import { mediaCountLabels } from './MediaMetadataFields'
import { RetryTime, useRetryClock } from './RetryTime'
import { TaskPages } from './TaskPages'
import { formatDuration, Icon, Modal, qualityLabel } from './ui'
import { orientationLabels } from './video-orientation'
import './batch-media.css'

export function scanReason(end: SubscriptionScanEnd | undefined) {
  switch (end?.reason) {
    case 'knownStreak': return '连续 ' + end.count + ' 项已检查，提前结束'
    case 'scanLimit': return '达到扫描上限'
    case 'sourceEnd': return '已扫描到列表末尾'
    case 'incomplete': return '扫描不完整'
    default: return ''
  }
}

const actions: Record<SubscriptionPreviewAction, string> = {
  download: '预计下载',
  reuse: '关联已有任务',
  known: '已检查',
  baseline: '首次记录',
  waitLive: '等待直播或回放',
  waitPublication: '等待发布日期',
  waitEngagement: '互动量待达标',
  skipLive: '按直播规则排除',
  skipRules: '筛选未通过',
}

const recordedActions = { ...actions, download: '已加入队列', reuse: '已关联任务' }

export function SubscriptionDecisions({ rows, recorded, disabled }: {
  rows: SubscriptionPreviewRow[]
  recorded?: boolean
  disabled?: boolean
}) {
  const [filter, setFilter] = useState<SubscriptionPreviewAction | 'all'>('all')
  const labels = recorded ? recordedActions : actions
  const totals = new Map<SubscriptionPreviewAction, number>()
  for (const item of rows) totals.set(item.action, (totals.get(item.action) ?? 0) + 1)
  const visible = rows.map((item, index) => ({ item, index })).filter(({ item }) => filter === 'all' || item.action === filter)
  return <>
    <div className="subscription-preview-filters" role="group" aria-label={recorded ? '按检查结果筛选' : '按预计处理筛选'}>
      <button className="secondary-button" type="button" aria-pressed={filter === 'all'} disabled={disabled}
        onClick={() => setFilter('all')}>全部 {rows.length}</button>
      {Object.entries(labels).map(([action, label]) => {
        const key = action as SubscriptionPreviewAction
        const count = totals.get(key) ?? 0
        return count > 0 && <button key={key} type="button" className="secondary-button" disabled={disabled}
          aria-pressed={filter === key} onClick={() => setFilter(key)}>{label} {count}</button>
      })}
    </div>
    <TaskPages key={filter} tasks={visible} label={recorded ? '本次检查条目' : '订阅预览条目'} listClassName="subscription-preview-list"
      empty="这次扫描没有返回可列出的条目。" renderTask={({ item, index }) => <div key={index} className="subscription-preview-row">
        <div><strong>{item.title}</strong>
          <p>{[item.author, item.duration === null ? null : formatDuration(item.duration), item.publishedOn,
            item.orientation && orientationLabels[item.orientation],
            item.sourceShortEdge && `来源 ${qualityLabel(item.sourceShortEdge)}`, ...mediaCountLabels(item)].filter(Boolean).join(' · ')}</p>
          {item.reason && <p className="subscription-row-reason">{item.reason}</p>}
        </div>
        <span className="task-badge" data-color={item.action === 'download' ? 'green' : item.action.startsWith('wait') ? 'amber' : 'neutral'}>{labels[item.action]}</span>
      </div>} />
  </>
}

export function SubscriptionPreview({ request, canScanFull, onApply, onClose }: {
  request: SubscriptionPreviewRequest
  canScanFull?: boolean
  onApply?: (forceFull: boolean) => Promise<void>
  onClose: () => void
}) {
  const [result, setResult] = useState<Preview>()
  const [full, setFull] = useState(request.kind === 'saved' && request.forceFull === true)
  const [revision, setRevision] = useState(0)
  const [loading, setLoading] = useState(true)
  const [applying, setApplying] = useState(false)
  const [error, setError] = useState('')
  const [retryAt, setRetryAt] = useState<number>()
  const attempt = useRef<{ request: SubscriptionPreviewRequest; revision: number; response: Promise<Preview> } | undefined>(undefined)
  const now = useRetryClock([retryAt])
  const waiting = retryAt !== undefined && retryAt > now
  const draft = request.kind === 'draft'
  const editingRules = request.kind === 'saved' && request.changes !== undefined
  const title = draft ? '预览首次检查' : editingRules ? '预览规则修改' : '预览下次检查'

  useEffect(() => {
    let current = true
    if (attempt.current?.revision !== revision || attempt.current.request !== request) {
      const query = request.kind === 'saved' ? { ...request, forceFull: full } : request
      attempt.current = { request, revision, response: api.previewSubscription(query) }
    }
    void attempt.current.response.then(
      value => {
        if (current) setResult(value)
      },
      failure => {
        if (current) {
          setError(message(failure))
          setRetryAt(rateLimitedUntil(failure))
        }
      },
    ).finally(() => { if (current) setLoading(false) })
    return () => { current = false }
  }, [request, full, revision])

  function refresh(forceFull = full) {
    setError('')
    setRetryAt(undefined)
    setResult(undefined)
    setLoading(true)
    setFull(forceFull)
    setRevision(previous => previous + 1)
  }

  async function apply() {
    if (!onApply || !result || applying || waiting) return
    setApplying(true)
    setError('')
    try {
      await onApply(full)
      onClose()
    } catch (failure) {
      setError(message(failure))
    } finally {
      setApplying(false)
    }
  }

  return <Modal title={title} className="batch-media-dialog subscription-preview" onClose={onClose} closeDisabled={applying}>
    <div className="batch-media-body">
      {loading && <p role="status" className="field-hint">正在读取来源并核对规则…</p>}
      {result && <>
        <div className="subscription-preview-heading">
          <strong>{result.name}</strong>
          <span>已扫描 {result.scanned} 项 · {scanReason(result.end)}</span>
        </div>
        {result.baseline && <p className="field-hint">{editingRules ? '这次检查会先记录已扫描的点播条目。勾选「下一次检查也处理符合规则的已有条目」后可预览补下已有内容。' :
          '首次检查记录现有点播条目，后续检查按规则下载新增内容。'}</p>}
        <SubscriptionDecisions rows={result.rows} disabled={applying} />
        {result.warnings.length > 0 && <details className="batch-media-warnings" open>
          <summary>{result.warnings.length} 条扫描提示</summary>
          <ul>{result.warnings.map((warning, index) => <li key={index}>{warning}</li>)}</ul>
        </details>}
        {editingRules ? <p className="field-hint">返回编辑并保存规则后，下次检查会按届时的来源内容处理。</p> :
          <p className="field-hint">预览用于核对规则。保存订阅或立即检查时，会按届时的来源内容处理。</p>}
      </>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
      {waiting && <p className="field-hint"><RetryTime until={retryAt} /></p>}
    </div>
    <div className="dialog-actions">
      <button type="button" className="secondary-button" disabled={applying} onClick={onClose}>{draft || editingRules ? '返回编辑' : '关闭'}</button>
      {canScanFull && !full && <button type="button" className="secondary-button" disabled={loading || applying || waiting}
        onClick={() => refresh(true)}>预览完整扫描</button>}
      {error && !result && <button type="button" className="secondary-button" disabled={loading || applying || waiting}
        onClick={() => refresh()}><Icon name="retry" tiny />重试预览</button>}
      {onApply && <button type="button" className="primary-button" disabled={loading || applying || waiting || !result}
        onClick={() => void apply()}>{applying ? '正在应用…' : draft ? '添加订阅' : full ? '开始完整扫描' : '立即检查'}</button>}
    </div>
  </Modal>
}
