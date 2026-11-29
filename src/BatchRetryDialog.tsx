import { useEffect, useState } from 'react'
import { api, message } from './api'
import type { GuidedRetryPreview, GuidedRetryRequest, GuidedRetryResult, GuidedRetrySkipped } from './api'
import { retryChangeLabels } from './retry-suggestion'
import { TaskPages } from './TaskPages'
import { Icon, Modal } from './ui'
import './batch-media.css'
import './batch-retry.css'

function defaultSelected(changes: GuidedRetryRequest['changes']) {
  return !changes.includes('wholeHls') && !changes.includes('removeQualityCap')
}

type TaskLinks = { ids: ReadonlySet<string>; open: (id: string) => void }

function SkippedTasks({ tasks, afterApply, open, taskLinks }: {
  tasks: GuidedRetrySkipped[]; afterApply?: boolean; open?: boolean; taskLinks?: TaskLinks
}) {
  if (!tasks.length) return null
  return <details className="guided-retry-skipped" open={open}>
    <summary>{tasks.length} 项{afterApply ? '未重新排队' : '需单独处理'}</summary>
    <TaskPages tasks={tasks} label="未应用修复的任务" listClassName="guided-retry-skipped-list" empty="暂无任务"
      renderTask={task => <div key={task.id}>
        <strong>{task.title}</strong><p>{task.reason}</p>
        {taskLinks?.ids.has(task.id) && <button type="button" className="media-link-button"
          aria-label={'查看任务 ' + task.title} onClick={() => taskLinks.open(task.id)}>查看任务</button>}
      </div>} />
  </details>
}

export default function BatchRetryDialog({ ids, onApply, onClose, taskLinks }: { ids: string[];
  onApply: (requests: GuidedRetryRequest[]) => Promise<GuidedRetryResult>; onClose: () => void; taskLinks?: TaskLinks }) {
  const [preview, setPreview] = useState<GuidedRetryPreview>()
  const [revision, setRevision] = useState(0)
  const [checked, setChecked] = useState<ReadonlySet<string>>(new Set())
  const [applying, setApplying] = useState(false)
  const [result, setResult] = useState<GuidedRetryResult>()
  const [error, setError] = useState('')
  const ready = preview?.rows.filter(row => row.kind === 'ready') ?? []
  const skipped = preview?.rows.filter(row => row.kind === 'skipped') ?? []
  const trackRepairs = ready.filter(row => defaultSelected(row.changes))
  const qualityRepairs = ready.filter(row => row.changes.includes('removeQualityCap'))
  const selected = ready.filter(row => checked.has(row.id))

  useEffect(() => {
    let current = true
    void api.previewGuidedRetries(ids).then(value => {
      if (!current) return
      setPreview(value)
      setChecked(new Set(value.rows.flatMap(row => row.kind === 'ready' && defaultSelected(row.changes) ? [row.id] : [])))
    }, failure => { if (current) setError(message(failure)) })
    return () => { current = false }
  }, [ids, revision])

  async function submit() {
    if (applying || !selected.length) return
    setApplying(true)
    setError('')
    try {
      setResult(await onApply(selected.map(({ id, changes }) => ({ id, changes }))))
    } catch (failure) {
      setError(message(failure))
    } finally {
      setApplying(false)
    }
  }

  return <Modal title="批量修复失败任务" className="batch-media-dialog guided-retry" onClose={onClose} closeDisabled={applying}>
    <div className="batch-media-body">
      {result ? <>
        <div className="guided-retry-result" role="status"><Icon name={result.applied ? 'check' : 'alert'} />
          <strong>已重新排队 {result.applied} 项</strong>
        </div>
        <SkippedTasks tasks={result.skipped} afterApply open taskLinks={taskLinks} />
      </> : preview ? <>
        {ready.length > 0 ? <>
          <p className="field-hint">勾选的任务将按下列修改重新下载。</p>
          <div className="batch-media-selection guided-retry-summary">
            <span role="status">已勾选 {selected.length} / {ready.length} 项</span>
            {trackRepairs.length > 0 && <button className="secondary-button" type="button" disabled={applying}
              onClick={() => setChecked(new Set([...checked, ...trackRepairs.map(row => row.id)]))}>全选选轨修复</button>}
            {qualityRepairs.length > 0 && <button className="secondary-button" type="button" disabled={applying}
              onClick={() => setChecked(new Set([...checked, ...qualityRepairs.map(row => row.id)]))}>全选画质修复</button>}
            <button className="media-link-button" type="button" disabled={applying || !selected.length}
              onClick={() => setChecked(new Set())}>清空</button>
          </div>
          <TaskPages tasks={ready} label="可批量修复的任务" listClassName="batch-media-list guided-retry-list" empty="暂无可批量修复的任务"
            renderTask={row => <label key={row.id}>
              <input type="checkbox" checked={checked.has(row.id)} disabled={applying} onChange={event => {
                const enabled = event.currentTarget.checked
                setChecked(previous => {
                  const next = new Set(previous)
                  if (enabled) next.add(row.id)
                  else next.delete(row.id)
                  return next
                })
              }} />
              <span><strong>{row.title}</strong><small>{row.source} · {row.changes.map(change => retryChangeLabels[change]).join(' · ')}</small>
                {row.changes.includes('wholeHls') && <small className="guided-retry-range">整条下载可能会增加时长和体积。</small>}</span>
            </label>} />
        </> : <p className="field-hint">这些任务需要单独处理。</p>}
        <SkippedTasks tasks={skipped} open={ready.length === 0} taskLinks={taskLinks} />
      </> : !error && <p className="field-hint" role="status">正在核对 {ids.length} 项失败任务…</p>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
    </div>
    <div className="dialog-actions">
      <button className="secondary-button" type="button" disabled={applying} onClick={onClose}>{result || (preview && !ready.length) ? '完成' : '关闭'}</button>
      {!preview && error && <button className="primary-button" type="button" onClick={() => {
        setError('')
        setRevision(current => current + 1)
      }}>重新核对</button>}
      {!result && ready.length > 0 && <button className="primary-button" type="button" disabled={applying || !selected.length} onClick={() => void submit()}>
        <Icon name="retry" tiny />{applying ? '正在重新排队…' : `应用并重试 ${selected.length} 项`}</button>}
    </div>
  </Modal>
}
