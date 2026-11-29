import { useCallback, useEffect, useRef, useState } from 'react'
import type { FormEvent } from 'react'
import { api, message } from './api'
import type { HistoryMergeMode, HistoryMergeOutput, HistoryMergeSource, OutputFile, Task } from './api'
import { formatSize } from './size-limits'
import { maxMergeInputs as maxFiles, mergeModes, minMergeInputs as minFiles } from './merge-modes'
import { Icon, Modal } from './ui'
import { historyJobId } from './history-operation'
import './history-merge.css'

type SelectedVideo = HistoryMergeSource & { taskTitle: string }
type Inventory =
  | { state: 'loading' }
  | { state: 'error'; detail: string }
  | { state: 'ready'; files: OutputFile[]; missingPrimary: boolean }
type Phase = 'idle' | 'merging' | 'cancelling'
type Receipt = HistoryMergeOutput & { jobId: string }
type Feedback = { kind: 'status' | 'alert'; text: string }

function fileKey(file: HistoryMergeSource) {
  return JSON.stringify([file.taskId, file.name])
}

export function HistoryMerge({ tasks }: { tasks: Task[] }) {
  const [open, setOpen] = useState(false)
  const videos = tasks.filter(task => task.options.mode === 'video' || (task.options.mode === 'pack' && task.options.packVideo))
    .reverse().sort((left, right) => (right.completedAt ?? 0) - (left.completedAt ?? 0))
  return <>
    <button className="secondary-button" type="button" disabled={!videos.length} onClick={() => setOpen(true)}>
      <Icon name="video" />合并视频
    </button>
    {open && <MergeDialog tasks={videos} onClose={() => setOpen(false)} />}
  </>
}

function MergeDialog({ tasks, onClose }: { tasks: Task[]; onClose: () => void }) {
  const [query, setQuery] = useState('')
  const [openTask, setOpenTask] = useState<string | null>(() => tasks[0]?.id ?? null)
  const [inventories, setInventories] = useState<ReadonlyMap<string, Inventory>>(() => new Map())
  const [selected, setSelected] = useState<SelectedVideo[]>([])
  const [mode, setMode] = useState<HistoryMergeMode>('compatible')
  const [phase, setPhase] = useState<Phase>('idle')
  const [receipt, setReceipt] = useState<Receipt | null>(null)
  const [locating, setLocating] = useState(false)
  const [feedback, setFeedback] = useState<Feedback | null>(null)
  const activeJob = useRef<string | null>(null)
  const cancellationRequested = useRef(false)
  const revealButton = useRef<HTMLButtonElement>(null)
  const keys = new Set(selected.map(fileKey))
  const tasksWithMissingFragments = new Set(tasks.filter(task => task.skippedFragments).map(task => task.id))
  const selectedWithMissingFragments = selected.filter(file => tasksWithMissingFragments.has(file.taskId)).length
  const atLimit = selected.length >= maxFiles
  const busy = phase !== 'idle'
  const valid = selected.length >= minFiles && selected.length <= maxFiles && keys.size === selected.length
  const search = query.trim().normalize('NFKC').toLocaleLowerCase()
  const visible = tasks.filter(task => [task.item.title, task.item.author, task.item.source]
    .filter(Boolean).join(' ').normalize('NFKC').toLocaleLowerCase().includes(search))

  const loadInventory = useCallback(async (id: string) => {
    setInventories(previous => new Map(previous).set(id, { state: 'loading' }))
    try {
      const result = await api.taskOutputs(id)
      setInventories(previous => new Map(previous).set(id, {
        state: 'ready', files: result.files.filter(file => file.kind === 'video'), missingPrimary: result.missingPrimary,
      }))
    } catch (failure) {
      setInventories(previous => new Map(previous).set(id, { state: 'error', detail: message(failure) }))
    }
  }, [])

  useEffect(() => {
    if (openTask && !inventories.has(openTask)) void loadInventory(openTask)
  }, [openTask, inventories, loadInventory])

  useEffect(() => () => {
    if (activeJob.current && !cancellationRequested.current) {
      void api.cancelHistoryOperation(activeJob.current).catch(() => {})
    }
  }, [])

  useEffect(() => {
    if (receipt) revealButton.current?.focus()
  }, [receipt])

  function toggleVideo(task: Task, file: OutputFile) {
    const key = fileKey({ taskId: task.id, name: file.name })
    setSelected(previous => {
      if (previous.some(entry => fileKey(entry) === key)) return previous.filter(entry => fileKey(entry) !== key)
      if (previous.length >= maxFiles) return previous
      return [...previous, { taskId: task.id, name: file.name, taskTitle: task.item.title }]
    })
    setFeedback(null)
  }

  function move(index: number, step: -1 | 1) {
    setSelected(previous => {
      const next = [...previous]
      const target = index + step
      if (target < 0 || target >= next.length) return previous
      const entry = next[index]
      next[index] = next[target]
      next[target] = entry
      return next
    })
    setFeedback(null)
  }

  async function startMerge(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (!valid || activeJob.current) return
    const id = historyJobId()
    activeJob.current = id
    cancellationRequested.current = false
    setFeedback(null)
    setPhase('merging')
    try {
      const result = await api.mergeHistory(selected.map(({ taskId, name }) => ({ taskId, name })), mode, id)
      if (result) setReceipt({ ...result, jobId: id })
      else setFeedback({ kind: 'status', text: '已取消，所选文件和顺序已保留。' })
    } catch (failure) {
      setFeedback({ kind: 'alert', text: message(failure) })
    } finally {
      activeJob.current = null
      cancellationRequested.current = false
      setPhase('idle')
    }
  }

  async function cancelMerge() {
    const id = activeJob.current
    if (!id || cancellationRequested.current) return
    cancellationRequested.current = true
    setPhase('cancelling')
    setFeedback(null)
    try {
      await api.cancelHistoryOperation(id)
    } catch (failure) {
      if (activeJob.current === id) {
        cancellationRequested.current = false
        setPhase('merging')
        setFeedback({ kind: 'alert', text: message(failure) })
      }
    }
  }

  async function revealResult() {
    if (!receipt) return
    setLocating(true)
    setFeedback(null)
    try {
      await api.revealHistoryVideo(receipt.jobId)
    } catch (failure) {
      setFeedback({ kind: 'alert', text: message(failure) })
    } finally {
      setLocating(false)
    }
  }

  if (receipt) return <Modal title="合并视频" className="history-merge-dialog" onClose={onClose} closeDisabled={locating}>
    <div className="merge-receipt" role="status">
      <span className="merge-receipt-icon"><Icon name="check" /></span>
      <div><strong>视频已保存</strong><p title={receipt.path}>{receipt.name}</p><small>{receipt.path}</small></div>
    </div>
    {receipt.skippedFragments && <p className="output-notice">合并来源曾跳过缺失分片，成品可能缺少部分内容。</p>}
    {feedback && <p className="dialog-error" role={feedback.kind}>{feedback.text}</p>}
    <div className="dialog-actions">
      <button className="secondary-button" type="button" disabled={locating} onClick={onClose}>完成</button>
      <button ref={revealButton} className="primary-button" type="button" disabled={locating}
        onClick={() => void revealResult()}><Icon name="folder" />打开成品位置</button>
    </div>
  </Modal>

  return <Modal title="合并视频" className="history-merge-dialog" onClose={onClose} closeDisabled={busy}>
    <form onSubmit={event => void startMerge(event)}>
      <p className="merge-intro">选择已下载的视频，按右侧顺序拼接并另存。</p>
      <div className="merge-columns">
        <section className="merge-pane" aria-labelledby="merge-library-heading">
          <div className="merge-pane-heading">
            <h3 id="merge-library-heading">已下载的视频</h3>
            <label className="merge-search"><Icon name="search" tiny />
              <input type="search" aria-label="搜索来源任务" placeholder="搜索来源任务" value={query}
                disabled={busy} onChange={event => setQuery(event.currentTarget.value)} data-autofocus />
            </label>
          </div>
          <div className="merge-pane-body">
            {visible.length ? <ul className="merge-library" aria-label="来源任务">
              {visible.map(task => {
                const expanded = openTask === task.id
                const inventory = inventories.get(task.id)
                return <li key={task.id} className="merge-task">
                  <button type="button" className="merge-task-toggle" aria-expanded={expanded}
                    aria-controls={'merge-output-' + task.id} disabled={busy}
                    onClick={() => setOpenTask(expanded ? null : task.id)}>
                    <span>
                      <strong title={task.item.title}>{task.item.title}</strong>
                      <small>{task.item.author || task.item.source}{task.skippedFragments && <> · <span className="task-media-warning">有缺段提示</span></>}</small>
                    </span>
                    <Icon name="chevron" tiny />
                  </button>
                  <div id={'merge-output-' + task.id} className="merge-task-inventory" hidden={!expanded}>
                    {expanded && (!inventory || inventory.state === 'loading') && <p className="merge-empty" role="status">正在读取成品…</p>}
                    {expanded && inventory?.state === 'error' && <div className="merge-load-error">
                      <p className="dialog-error" role="alert">{inventory.detail}</p>
                      <button className="secondary-button" type="button" disabled={busy} onClick={() => void loadInventory(task.id)}>重试</button>
                    </div>}
                    {expanded && inventory?.state === 'ready' && <>
                      {!inventory.files.length && <p className="merge-empty">没有可合并的视频文件。</p>}
                      {inventory.missingPrimary && <p className="merge-empty">部分成品无法访问。</p>}
                      {inventory.files.map(file => {
                        const checked = keys.has(fileKey({ taskId: task.id, name: file.name }))
                        return <label className="merge-file-choice" key={file.name}>
                          <input type="checkbox" checked={checked} disabled={busy || (atLimit && !checked)}
                            aria-label={'选择 ' + file.name} onChange={() => toggleVideo(task, file)} />
                          <span title={file.name}>{file.name}</span><small>{formatSize(file.bytes)}</small>
                        </label>
                      })}
                    </>}
                  </div>
                </li>
              })}
            </ul> : <p className="merge-empty">没有匹配的来源任务。</p>}
          </div>
        </section>
        <section className="merge-pane" aria-labelledby="merge-order-heading">
          <div className="merge-pane-heading">
            <h3 id="merge-order-heading">合并顺序</h3>
            <span className="merge-count">{selected.length} / {maxFiles} 个文件</span>
          </div>
          <div className="merge-pane-body">
            {selected.length ? <ol className="merge-order" aria-label="已选文件的合并顺序">
              {selected.map((file, index) => <li key={fileKey(file)}>
                <span className="merge-position" aria-hidden="true">{index + 1}</span>
                <span className="merge-order-file"><strong title={file.name}>{file.name}</strong><small title={file.taskTitle}>{file.taskTitle}</small></span>
                <div className="merge-order-actions">
                  <button type="button" className="icon-button merge-move-up" disabled={busy || index === 0}
                    aria-label={'上移 ' + file.name} title="上移" onClick={() => move(index, -1)}><Icon name="arrow" tiny /></button>
                  <button type="button" className="icon-button merge-move-down" disabled={busy || index === selected.length - 1}
                    aria-label={'下移 ' + file.name} title="下移" onClick={() => move(index, 1)}><Icon name="arrow" tiny /></button>
                  <button type="button" className="icon-button" disabled={busy}
                    aria-label={'移除 ' + file.name} title="移除" onClick={() => {
                      setSelected(previous => previous.filter(entry => fileKey(entry) !== fileKey(file)))
                      setFeedback(null)
                    }}><Icon name="x" tiny /></button>
                </div>
              </li>)}
            </ol> : <p className="merge-empty">勾选左侧文件，按选中顺序添加。</p>}
          </div>
        </section>
      </div>

      <fieldset className="merge-modes" disabled={busy}>
        <legend>输出方式</legend>
        <label className="merge-mode">
          <input type="radio" name="history-merge-mode" checked={mode === 'compatible'} onChange={() => { setMode('compatible'); setFeedback(null) }} />
          <span><strong>兼容合并 · MP4</strong><small>{mergeModes.compatible.description}</small></span>
        </label>
        <label className="merge-mode">
          <input type="radio" name="history-merge-mode" checked={mode === 'copy'} onChange={() => { setMode('copy'); setFeedback(null) }} />
          <span><strong>无损拼接 · MKV</strong><small>{mergeModes.copy.description}</small></span>
        </label>
      </fieldset>
      {selectedWithMissingFragments > 0 && <p className="output-notice">
        已选 {selectedWithMissingFragments} 个有缺段提示的视频，合并成品可能缺少部分内容。
      </p>}
      <p className="merge-status">章节和外置字幕保留在原处。</p>
      {feedback && <p className={feedback.kind === 'alert' ? 'dialog-error' : 'merge-status'} role={feedback.kind}>{feedback.text}</p>}
      {busy && <p className="merge-status" role="status">{phase === 'cancelling' ? '正在取消合并…' : '等待选择保存位置或合并完成…'}</p>}
      <div className="dialog-actions merge-actions">
        {!busy && <span className="merge-limit">选择 {minFiles}–{maxFiles} 个不同的视频文件</span>}
        {busy
          ? <button className="secondary-button" type="button" disabled={phase === 'cancelling'} onClick={() => void cancelMerge()}>取消合并</button>
          : <button className="secondary-button" type="button" onClick={onClose}>取消</button>}
        <button className="primary-button" type="submit" disabled={busy || !valid}>
          <Icon name="folder" />{busy ? '正在合并…' : '选择保存位置…'}
        </button>
      </div>
    </form>
  </Modal>
}
