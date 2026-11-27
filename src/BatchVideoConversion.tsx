import { useState } from 'react'
import { api, message } from './api'
import type { BatchFileProgress, BatchVideoDiscovery, BatchVideoReceipt, HistoryMergeSource, HistoryVideoFormat, Task } from './api'
import { VideoConversionFormatPicker } from './ConvertHistoryVideo'
import { historyJobId } from './history-operation'
import { BatchMediaSelection } from './BatchMediaSelection'
import { Icon, Modal } from './ui'
import './batch-media.css'

const taskLimit = 100
const fileKey = (file: HistoryMergeSource) => JSON.stringify([file.taskId, file.name])

export default function BatchVideoConversion({ tasks, onClose }: { tasks: Task[]; onClose: () => void }) {
  const [checkedTasks, setCheckedTasks] = useState<ReadonlySet<string>>(() => new Set(tasks.length === 1 ? [tasks[0].id] : []))
  const [checkedFiles, setCheckedFiles] = useState<ReadonlySet<string>>(new Set())
  const [plan, setPlan] = useState<BatchVideoDiscovery>()
  const [planning, setPlanning] = useState(false)
  const [format, setFormat] = useState<HistoryVideoFormat>('mp4')
  const [job, setJob] = useState<string>()
  const [stopping, setStopping] = useState(false)
  const [progress, setProgress] = useState<BatchFileProgress>()
  const [finished, setFinished] = useState<{ receipt: BatchVideoReceipt; id: string; requested: number }>()
  const [error, setError] = useState('')
  const busy = planning || job !== undefined
  const selectedFiles = plan?.files.filter(file => checkedFiles.has(fileKey(file))) ?? []
  const saved = finished?.receipt.results.filter(result => result.output) ?? []
  const failed = finished?.receipt.results.filter(result => result.error) ?? []

  async function prepare() {
    setPlanning(true)
    setError('')
    try {
      const result = await api.prepareHistoryVideoBatch(tasks.filter(task => checkedTasks.has(task.id)).map(task => task.id))
      setPlan(result)
      setCheckedFiles(new Set(result.files.slice(0, result.limit).map(fileKey)))
      setFinished(undefined)
    } catch (failure) {
      setError(message(failure))
    } finally {
      setPlanning(false)
    }
  }

  async function start() {
    if (busy || !selectedFiles.length) return
    const id = historyJobId()
    setJob(id)
    setProgress(undefined)
    setError('')
    try {
      const receipt = await api.convertHistoryVideoBatch(selectedFiles.map(({ taskId, name }) => ({ taskId, name })), format, id, setProgress)
      if (receipt) {
        const completed = new Set(receipt.results.filter(result => result.output).map(fileKey))
        setCheckedFiles(previous => new Set([...previous].filter(key => !completed.has(key))))
        setFinished({ receipt, id, requested: selectedFiles.length })
      }
    } catch (failure) {
      setError(message(failure))
    } finally {
      setJob(undefined)
      setStopping(false)
    }
  }

  async function stop() {
    if (!job) return
    setStopping(true)
    try {
      await api.cancelHistoryOperation(job)
    } catch (failure) {
      setError(message(failure))
      setStopping(false)
    }
  }

  async function reveal() {
    if (!finished) return
    try {
      await api.revealHistoryTrackExport(finished.id)
    } catch (failure) {
      setError(message(failure))
    }
  }

  return <Modal title="批量转换视频" className="batch-media-dialog" onClose={onClose} closeDisabled={busy}>
    <div className="batch-media-body">
      {plan ? <>
        <BatchMediaSelection empty="当前没有可转换的视频。" key="files" entries={plan.files} checked={checkedFiles} onChange={setCheckedFiles} itemKey={fileKey}
          title={file => file.name} detail={file => file.title} label="待转换视频" unit="视频文件" limit={plan.limit} busy={busy} />
        {!!plan.warnings.length && <details className="batch-media-warnings" open={!plan.files.length}>
          <summary>{plan.warnings.length} 项需要检查</summary>
          <ul>{plan.warnings.map((warning, index) => <li key={index}>{warning}</li>)}</ul>
        </details>}
        {!!plan.files.length && <VideoConversionFormatPicker format={format} disabled={busy} onChange={setFormat} />}
      </> : <BatchMediaSelection empty="当前没有可转换的视频。" key="tasks" entries={tasks} checked={checkedTasks} onChange={setCheckedTasks} itemKey={task => task.id}
        title={task => task.item.title} detail={task => task.item.source} label="历史视频任务" unit="历史任务" limit={taskLimit} busy={busy} />}
      {job && <div className="batch-media-progress" role="status">
        <p>{progress ? `已处理 ${progress.finished} / ${progress.total} 个文件，正在转换 ${progress.current}` : '正在选择保存目录…'}</p>
        <progress aria-label="批量转换进度" max={progress?.total} value={progress?.finished} />
      </div>}
      {finished && !job && <section className="batch-media-result" aria-label="批量转换结果">
        <p role="status">已保存 {saved.length} 个视频{failed.length > 0 && ` · ${failed.length} 项失败`}
          {finished.receipt.cancelled && ` · 已停止，${finished.requested - finished.receipt.results.length} 项未处理`}</p>
        {saved.length > 0 && <details><summary>查看已保存的文件</summary>
          <ul>{saved.map(result => <li key={fileKey(result)}>{result.output}</li>)}</ul>
        </details>}
        {failed.length > 0 && <ul>{failed.map(result => <li key={fileKey(result)}>{result.name} · {result.error}</li>)}</ul>}
        {finished.receipt.directory && <button type="button" className="media-link-button" title={finished.receipt.directory}
          onClick={() => void reveal()}><Icon name="folder" tiny />打开转换文件夹</button>}
      </section>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
    </div>
    <div className="dialog-actions">
      {job ? <button type="button" className="secondary-button" disabled={stopping} onClick={() => void stop()}>
        {stopping ? '正在停止…' : '停止本批转换'}</button> : <button type="button" className="secondary-button" disabled={busy} onClick={() => {
          if (!plan) onClose()
          else { setPlan(undefined); setFinished(undefined); setError('') }
        }}>{plan ? '返回选择任务' : '取消'}</button>}
      {finished && !selectedFiles.length ? <button type="button" className="primary-button" onClick={onClose}>完成</button> :
        plan ? <button type="button" className="primary-button" disabled={busy || !selectedFiles.length}
          onClick={() => void start()}>{selectedFiles.length ? `转换 ${selectedFiles.length} 个视频` : '转换视频'}</button> :
        <button type="button" className="primary-button" disabled={busy || !checkedTasks.size}
          onClick={() => void prepare()}>{planning ? '正在核对…' : '核对成品'}</button>}
    </div>
  </Modal>
}
