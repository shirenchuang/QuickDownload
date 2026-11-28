import { useState } from 'react'
import { open } from '@tauri-apps/plugin-dialog'
import { api, message } from './api'
import type { PendingMovePlan, PendingMoveProgress, PendingMoveReceipt, Task } from './api'
import { historyJobId } from './history-operation'
import { formatSize } from './size-limits'
import { Icon, Modal } from './ui'
import './batch-media.css'
import './pending-move.css'

export default function PendingMoveDialog({ tasks, defaultDestination, onMoved, onClose }: {
  tasks: Task[]
  defaultDestination: string
  onMoved: () => Promise<void>
  onClose: () => void
}) {
  const [plan, setPlan] = useState<PendingMovePlan>()
  const [folder, setFolder] = useState('')
  const [checking, setChecking] = useState(false)
  const [restart, setRestart] = useState(false)
  const [job, setJob] = useState<string>()
  const [cancelling, setCancelling] = useState(false)
  const [progress, setProgress] = useState<PendingMoveProgress>()
  const [receipt, setReceipt] = useState<PendingMoveReceipt>()
  const [error, setError] = useState('')
  const [status, setStatus] = useState('')
  const busy = checking || Boolean(job)
  const ids = tasks.map(task => task.id)
  const moves = plan?.rows.filter(row => row.mode !== 'current') ?? []
  const moveCount = moves.length
  const restartCount = moves.filter(row => row.mode === 'restart').length
  const retryCount = moves.filter(row => row.status === 'failed').length

  async function inspect(destination: string) {
    setPlan(undefined)
    setFolder(destination)
    setRestart(false)
    try {
      setPlan(await api.previewPendingMove(ids, destination))
    } catch (failure) {
      setError(message(failure))
    }
  }

  async function choose() {
    setChecking(true)
    setError('')
    setStatus('')
    try {
      const chosen = await open({ title: '选择新的保存位置', directory: true, multiple: false,
        defaultPath: (folder || defaultDestination) || undefined })
      if (typeof chosen === 'string') await inspect(chosen)
    } catch (failure) {
      setError(message(failure))
    } finally {
      setChecking(false)
    }
  }

  async function move() {
    if (!plan || busy || !moveCount || (restartCount && !restart)) return
    const id = historyJobId()
    setJob(id)
    setError('')
    setStatus('')
    setProgress(undefined)
    try {
      const moved = await api.movePendingTasks(ids, plan.destination, plan.token, restart, id, setProgress)
      if (moved) {
        setReceipt(moved)
        await onMoved()
      } else setStatus('已取消更换保存位置。')
    } catch (failure) {
      setError(message(failure))
      setPlan(undefined)
    } finally {
      setJob(undefined)
      setCancelling(false)
    }
  }

  async function cancel() {
    if (!job) return
    setCancelling(true)
    try {
      await api.cancelHistoryOperation(job)
    } catch (failure) {
      setError(message(failure))
      setCancelling(false)
    }
  }

  return <Modal title="更换保存位置" className="batch-media-dialog pending-move" onClose={onClose} closeDisabled={busy}>
    <div className="batch-media-body">
      {folder && <p className="pending-move-path" title={folder}><Icon name="folder" tiny /><span>{folder}</span></p>}
      {!receipt && <>
        {!plan && !checking && <p className="field-hint">为 {tasks.length} 项任务选择新的保存文件夹。</p>}
        {checking && <p className="field-hint" role="status">正在核对保存位置…</p>}
        {plan && <ul className="pending-move-rows" aria-label="保存位置核对结果">
          {plan.rows.map(row => <li key={row.id}>
            <strong>{row.title}</strong>
            <span title={row.oldDestination}>{row.oldDestination}</span>
            <small>{row.mode === 'current' ? '已在此位置' : row.mode === 'restart' ? '原暂存无法读取，将从头下载' :
              row.mode === 'copy' ? `${row.publishPending ? '迁移已完成的暂存成品' : '迁移已下载的部分'} · ${row.files} 个文件 · ${formatSize(row.bytes)}` : '从新位置开始下载'}
              {row.status === 'paused' && ' · 保持暂停'}
              {row.status === 'failed' && row.mode !== 'current' && ' · 重新排队'}</small>
          </li>)}
        </ul>}
        {restartCount > 0 && <label className="checkline pending-move-restart">
          <input type="checkbox" disabled={busy} checked={restart} onChange={event => setRestart(event.currentTarget.checked)} />
          同意这 {restartCount} 项任务在新位置从头下载
        </label>}
      </>}
      {job && !receipt && <div className="batch-media-progress" role="status">
        <p>{progress ? `已处理 ${progress.completedTasks} / ${progress.totalTasks} 项 · ${progress.current}` : '正在准备迁移…'}</p>
        {progress && <progress aria-label="暂存迁移进度" value={progress.totalBytes ? progress.copiedBytes : progress.completedTasks}
          max={progress.totalBytes || progress.totalTasks} />}
      </div>}
      {receipt && <div className="pending-move-result" role="status">
        <Icon name="check" /><div><strong>已更换 {receipt.moved} 项任务的保存位置</strong>
          {receipt.copiedFiles > 0 && <p>已迁移 {receipt.copiedFiles} 个暂存文件。</p>}
          {receipt.restarted > 0 && <p>{receipt.restarted} 项将在新位置从头下载。</p>}
          {receipt.retriedFailed > 0 && <p>{receipt.retriedFailed} 项失败任务已重新排队。</p>}
          {receipt.sourceFoldersKept > 0 && <p>旧位置仍保留 {receipt.sourceFoldersKept} 个暂存目录。</p>}
        </div>
      </div>}
      {status && <p className="field-hint" role="status">{status}</p>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
    </div>
    <div className="dialog-actions">
      {receipt ? <button className="primary-button" type="button" disabled={busy} onClick={onClose}>完成</button> : job ?
        <button className="secondary-button" type="button" disabled={cancelling} onClick={() => void cancel()}>{cancelling ? '正在停止…' : '停止迁移'}</button> : <>
          <button className="secondary-button" type="button" disabled={busy} onClick={onClose}>取消</button>
          <button className={plan ? 'secondary-button' : 'primary-button'} type="button" disabled={busy} data-autofocus onClick={() => void choose()}>
            <Icon name="folder" tiny />{folder ? '另选文件夹…' : '选择文件夹…'}</button>
          {folder && !plan && !checking && <button className="secondary-button" type="button" onClick={async () => {
            setChecking(true)
            setError('')
            try { await inspect(folder) } finally { setChecking(false) }
          }}>重新核对</button>}
          {plan && <button className="primary-button" type="button" disabled={busy || !moveCount || (restartCount > 0 && !restart)}
            onClick={() => void move()}>{retryCount === 1 && moveCount === 1 ? '更换位置并重试' : `更换 ${moveCount} 项保存位置`}</button>}
        </>}
    </div>
  </Modal>
}
