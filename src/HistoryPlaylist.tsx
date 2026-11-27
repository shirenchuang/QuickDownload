import { useId, useState } from 'react'
import { api, message } from './api'
import type { HistoryMergeOutput, HistoryPlaylistPreview, PlaylistFile, Task } from './api'
import { BatchMediaSelection } from './BatchMediaSelection'
import { historyJobId } from './history-operation'
import { Icon, Modal } from './ui'
import './batch-media.css'
import './history-merge.css'
import './history-playlist.css'

const taskLimit = 100
const fileKey = (file: PlaylistFile) => JSON.stringify([file.taskId, file.name])

export default function HistoryPlaylist({ tasks, onClose }: { tasks: Task[]; onClose: () => void }) {
  const [checked, setChecked] = useState<ReadonlySet<string>>(new Set())
  const [preview, setPreview] = useState<HistoryPlaylistPreview>()
  const [files, setFiles] = useState<PlaylistFile[]>([])
  const [relative, setRelative] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [receipt, setReceipt] = useState<(HistoryMergeOutput & { jobId: string })>()
  const headingId = useId()
  const keys = new Set(files.map(fileKey))
  const selectedIds = tasks.filter(task => checked.has(task.id)).map(task => task.id)
  const limit = preview?.limit ?? taskLimit
  const firstItem = tasks.find(task => task.id === files[0]?.taskId)?.item
  const indexes = new Map(firstItem?.playlistTitle ? tasks.filter(task => checked.has(task.id) &&
    task.item.source === firstItem.source && task.item.playlistTitle === firstItem.playlistTitle)
    .map(task => [task.id, task.item.sourceIndex ?? task.item.playlistIndex]) : [])
  const canSort = files.length > 1 && files.every(file => indexes.get(file.taskId) != null)

  async function inspect() {
    if (!selectedIds.length || busy) return
    setBusy(true)
    setError('')
    try {
      const next = await api.prepareHistoryPlaylist(selectedIds)
      setPreview(next)
      setFiles(next.files.filter(file => file.selectedByDefault).slice(0, next.limit))
    } catch (failure) {
      setError(message(failure))
    } finally {
      setBusy(false)
    }
  }

  function move(index: number, step: -1 | 1) {
    const next = [...files]
    const other = index + step
    if (other < 0 || other >= next.length) return
    next[index] = files[other]
    next[other] = files[index]
    setFiles(next)
  }

  async function save() {
    if (!files.length || busy) return
    setBusy(true)
    setError('')
    const jobId = historyJobId()
    try {
      const result = await api.exportHistoryPlaylist(files.map(({ taskId, name }) => ({ taskId, name })), relative, jobId)
      if (result) setReceipt({ ...result, jobId })
    } catch (failure) {
      setError(message(failure))
    } finally {
      setBusy(false)
    }
  }

  async function openResult(open: (jobId: string) => Promise<void>) {
    if (!receipt || busy) return
    setError('')
    setBusy(true)
    try {
      await open(receipt.jobId)
    } catch (failure) {
      setError(message(failure))
    } finally {
      setBusy(false)
    }
  }

  return <Modal title="导出播放清单" className="batch-media-dialog history-merge-dialog history-playlist"
    onClose={onClose} closeDisabled={busy}>
    <div className="batch-media-body">
      {receipt ? <div className="merge-receipt" role="status">
        <span className="merge-receipt-icon"><Icon name="check" /></span>
        <div><strong>{receipt.name}</strong><p>已保存 {files.length} 个文件的播放顺序</p><small>{receipt.path}</small></div>
      </div> : !preview ? <BatchMediaSelection entries={tasks} checked={checked} onChange={setChecked}
        itemKey={task => task.id} title={task => task.item.title} detail={task => task.item.playlistTitle || task.item.source}
        label="播放清单的历史任务" unit="任务" empty="当前范围没有可播放的下载记录。" limit={taskLimit} busy={busy} /> : <>
        <div className="merge-columns">
          <section className="merge-pane" aria-labelledby={`${headingId}-files`}>
            <div className="merge-pane-heading"><h3 id={`${headingId}-files`}>可播放成品</h3><span className="merge-count">{preview.files.length} 个</span></div>
            <div className="merge-pane-body">
              {preview.files.length ? <ul className="batch-media-list playlist-file-list" aria-labelledby={`${headingId}-files`}>
                {preview.files.map(file => {
                  const key = fileKey(file)
                  const selected = keys.has(key)
                  return <li key={key}><label>
                    <input type="checkbox" checked={selected} disabled={busy || (!selected && files.length >= limit)}
                      onChange={() => setFiles(selected ? files.filter(item => fileKey(item) !== key) : [...files, file])} />
                    <span><strong>{file.name}</strong><small>{file.video ? '视频' : '音频'} · {file.title}</small></span>
                  </label></li>
                })}
              </ul> : <p className="merge-empty">没有可播放成品。可返回选择其他任务。</p>}
            </div>
          </section>
          <section className="merge-pane" aria-labelledby={`${headingId}-order`}>
            <div className="merge-pane-heading"><h3 id={`${headingId}-order`}>播放顺序</h3><span className="merge-count" role="status">{files.length} / {limit} 个</span></div>
            <div className="merge-pane-body">
              {files.length ? <ol className="merge-order" aria-labelledby={`${headingId}-order`}>
                {files.map((file, index) => <li key={fileKey(file)}>
                  <span className="merge-position" aria-hidden="true">{index + 1}</span>
                  <span className="merge-order-file"><strong title={file.name}>{file.name}</strong></span>
                  <div className="merge-order-actions">
                    <button type="button" className="icon-button merge-move-up" aria-label={'上移 ' + file.name}
                      disabled={busy || index === 0} onClick={() => move(index, -1)}><Icon name="arrow" tiny /></button>
                    <button type="button" className="icon-button merge-move-down" aria-label={'下移 ' + file.name}
                      disabled={busy || index === files.length - 1} onClick={() => move(index, 1)}><Icon name="arrow" tiny /></button>
                  </div>
                </li>)}
              </ol> : <p className="merge-empty">勾选成品即可加入。</p>}
            </div>
            {files.length > 1 && <div className="playlist-order-actions">
              {canSort && <button type="button" className="media-link-button" disabled={busy}
                onClick={() => setFiles([...files].sort((a, b) => Number(indexes.get(a.taskId)) - Number(indexes.get(b.taskId))))}>按选集编号</button>}
              <button type="button" className="media-link-button" disabled={busy} onClick={() => setFiles([...files].reverse())}>反转顺序</button>
            </div>}
          </section>
        </div>
        {preview.warnings.length > 0 && <details className="batch-media-warnings" open>
          <summary>{preview.warnings.length} 项需要检查</summary>
          <ul>{preview.warnings.map((warning, index) => <li key={index}>{warning}</li>)}</ul>
        </details>}
        {preview.files.length > 0 && <div className="playlist-destination">
          <p className="field-hint">M3U8 清单引用电脑上的成品文件，可交给支持清单的播放器。</p>
          <label className="checkline"><input type="checkbox" checked={relative} disabled={busy}
            onChange={event => setRelative(event.currentTarget.checked)} />使用相对路径</label>
          {relative && <p className="field-hint">将清单存到成品的共同上级文件夹。一起迁移时，保留原有目录结构。</p>}
        </div>}
      </>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
    </div>
    <div className="dialog-actions merge-actions">
      {receipt ? <>
        <button className="secondary-button" type="button" disabled={busy} onClick={onClose}>完成</button>
        <button className="secondary-button" type="button" disabled={busy} onClick={() => void openResult(api.revealHistoryVideo)}><Icon name="folder" tiny />定位清单</button>
        <button className="primary-button" type="button" disabled={busy} onClick={() => void openResult(api.openHistoryVideo)}><Icon name="play" tiny />打开清单</button>
      </> : <>
        <button className="secondary-button" type="button" disabled={busy} onClick={preview ? () => {
          setPreview(undefined)
          setError('')
        } : onClose}>{preview ? '返回选择任务' : '取消'}</button>
        {preview ? <button className="primary-button" type="button" disabled={busy || !files.length} onClick={() => void save()}>
          {busy ? '正在保存…' : '保存 M3U8…'}</button> : <button className="primary-button" type="button" disabled={busy || !selectedIds.length}
          onClick={() => void inspect()}>{busy ? '正在核对…' : '选择播放文件'}</button>}
      </>}
    </div>
  </Modal>
}
