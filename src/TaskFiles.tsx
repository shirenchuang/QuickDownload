import { lazy, Suspense, useState } from 'react'
import { api, mediaIdentity, message } from './api'
import type { DownloadOptions, EnqueueResult, Task, TaskFile, TaskFilePreview, TaskFileResult } from './api'
import type { EnqueueDraft } from './DownloadPreview'
import { DownloadPlanEditor } from './Inspector'
import type { DownloadEditorContext } from './Inspector'
import { describeContent } from './download-content'
import { clipRanges } from './clips'
import { hlsSectionLabel } from './HlsSections'
import { Icon, Modal } from './ui'
import './task-files.css'

const maxTasks = 200
const DownloadPreview = lazy(() => import('./DownloadPreview'))

type Props = {
  tasks: Task[]
  disabled: boolean
  editorContext: DownloadEditorContext
  onAdded: (result: TaskFileResult) => void
  onPlanAdded: (result: EnqueueResult, planned: boolean) => void
  onOpenLibraryTask: (id: string) => void
  onExported: (count: number) => void
}

export function TaskFiles(props: Props) {
  const [open, setOpen] = useState(false)
  return <>
    <button className="secondary-button" type="button" disabled={props.disabled} onClick={() => setOpen(true)}>
      <Icon name="folder" />任务文件
    </button>
    {open && <TaskFileDialog {...props} onClose={() => setOpen(false)} />}
  </>
}

function detail(options: DownloadOptions, index?: number | null) {
  const clips = clipRanges(options).length
  return [describeContent(options), index ? '选集 ' + index : '', hlsSectionLabel(options.hlsSections),
    clips ? clips + ' 个片段' : ''].filter(Boolean).join(' · ')
}

function TaskFileDialog({ tasks, editorContext, onAdded, onPlanAdded, onOpenLibraryTask, onExported, onClose }: Props & { onClose: () => void }) {
  const available = tasks.filter(task => !task.batchMerge)
  const [screen, setScreen] = useState<'menu' | 'export' | 'import'>('menu')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [query, setQuery] = useState('')
  const [checked, setChecked] = useState<ReadonlySet<string>>(() => new Set())
  const [loaded, setLoaded] = useState<{ file: TaskFile; preview: TaskFilePreview }>()
  const [restored, setRestored] = useState<{ filename: string; draft: EnqueueDraft; sourceItems: EnqueueDraft['items'] }>()
  const [editing, setEditing] = useState<{ items: EnqueueDraft['items']; unchecked: ReadonlySet<string>; focus?: 'audio' | 'transcription' }>()
  const [revision, setRevision] = useState(0)
  const visible = available.filter(task => [task.item.title, task.item.source, task.item.url].some(value =>
    value.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase())))
  const selected = available.filter(task => checked.has(task.id))
  const allVisible = visible.length > 0 && visible.every(task => checked.has(task.id))
  const pending = loaded?.file.tasks.filter((_, index) => checked.has(String(index))) ?? []

  function showExport() {
    setChecked(new Set(available.length <= maxTasks ? available.map(task => task.id) : []))
    setError('')
    setScreen('export')
  }

  async function readFile() {
    setBusy(true)
    setError('')
    try {
      const file = await api.importTaskFile()
      if (!file) return
      if (file.plan) {
        setRestored({ filename: file.fileName, draft: file.plan, sourceItems: file.plan.items })
        return
      }
      const preview = await api.previewTaskFile(file.tasks)
      setLoaded({ file, preview })
      setChecked(new Set(preview.rows.flatMap((row, index) => row.duplicate || row.reason ? [] : [String(index)])))
      setScreen('import')
    } catch (failure) {
      setError(message(failure))
    } finally {
      setBusy(false)
    }
  }

  if (restored) {
    const { filename, draft, sourceItems } = restored
    function startEditing(excluded?: ReadonlySet<string>, focus?: 'audio' | 'transcription') {
      const selected = new Set(draft.items.map(mediaIdentity))
      const unchecked = new Set(excluded)
      const otherItems = sourceItems.filter(item => !selected.has(mediaIdentity(item)))
      for (const item of otherItems) unchecked.add(mediaIdentity(item))
      setEditing({ items: [...draft.items, ...otherItems], unchecked, focus })
    }
    return <Suspense fallback={<Modal title="打开下载计划" onClose={() => setRestored(undefined)}>
      <p className="detail-text" role="status">正在打开下载计划…</p>
    </Modal>}>
      <DownloadPreview key={revision} draft={draft} defaultDestination={editorContext.defaultDestination}
        onOpenLibraryTask={onOpenLibraryTask}
        restored={{ filename, transcription: editorContext.transcription, editing: Boolean(editing), onEdit: startEditing }}
        onAdjustAudio={excluded => startEditing(excluded, 'audio')}
        onPreferencesChange={preferences => setRestored({ ...restored, draft: { ...draft, preferences } })}
        onReorder={items => setRestored({ ...restored, draft: { ...draft, items } })}
        onClose={() => setRestored(undefined)} onConfirm={async (allowDuplicate, excluded) => {
          const items = excluded ? draft.items.filter(item => !excluded.has(mediaIdentity(item))) : draft.items
          const result = await api.enqueue(items, draft.options, { ...draft.preferences, allowDuplicate })
          if (draft.preferences.batchMerge && !result.mergeId) return false
          onPlanAdded(result, draft.preferences.scheduledAt !== undefined)
          onClose()
          return true
        }} />
      {editing && <DownloadPlanEditor context={editorContext} draft={{ ...draft, items: editing.items }} unchecked={editing.unchecked} focus={editing.focus}
        onClose={() => setEditing(undefined)} onApply={edited => {
          setRestored({ ...restored, draft: edited })
          setRevision(previous => previous + 1)
          setEditing(undefined)
        }} />}
    </Suspense>
  }

  async function submit() {
    if (busy) return
    setBusy(true)
    setError('')
    try {
      if (screen === 'export' && selected.length) {
        const count = await api.exportTaskFile(selected.map(task => task.id))
        if (count === null) return
        onExported(count)
      } else if (screen === 'import' && pending.length) {
        const result = await api.addTaskFile(pending)
        onAdded(result)
      } else {
        return
      }
      onClose()
    } catch (failure) {
      setError(message(failure))
    } finally {
      setBusy(false)
    }
  }

  function toggle(key: string) {
    setChecked(previous => {
      const next = new Set(previous)
      if (!next.delete(key) && next.size < maxTasks) next.add(key)
      return next
    })
  }

  return <Modal title={screen === 'export' ? '导出下载任务' : screen === 'import' ? '核对导入任务' : '下载任务文件'}
    onClose={onClose} closeDisabled={busy} className="task-file-dialog">
    {screen === 'menu' && <>
      <p className="detail-text">打开已保存的下载计划，或用 JSON 文件迁移已入队的下载任务。</p>
      <div className="dialog-actions">
        <button className="secondary-button" type="button" disabled={busy || !available.length} onClick={showExport}>选择要导出的任务</button>
        <button className="primary-button" type="button" disabled={busy} onClick={() => void readFile()} data-autofocus>
          <Icon name="folder" />{busy ? '正在读取…' : '打开任务文件…'}
        </button>
      </div>
    </>}
    {screen === 'export' && <>
      <p className="detail-text">每个文件最多 {maxTasks} 项。文件包含原始链接，分享前请核对。</p>
      <div className="task-file-toolbar">
        <input type="search" aria-label="搜索可导出的任务" placeholder="搜索标题、来源或链接" value={query}
          onChange={event => setQuery(event.target.value)} disabled={busy} />
        <button type="button" className="secondary-button" disabled={busy || !visible.length || (!allVisible && checked.size >= maxTasks)}
          onClick={() => setChecked(previous => {
            const next = new Set(previous)
            for (const task of visible) {
              if (allVisible) next.delete(task.id)
              else if (next.size < maxTasks) next.add(task.id)
            }
            return next
          })}>{allVisible ? '取消当前列表勾选' : '勾选当前列表'}</button>
      </div>
      <ul className="task-file-list" aria-label="可导出的任务">
        {visible.map(task => <li key={task.id}><label>
          <input type="checkbox" checked={checked.has(task.id)} disabled={busy || (!checked.has(task.id) && checked.size >= maxTasks)}
            onChange={() => toggle(task.id)} aria-label={task.item.title} />
          <span><strong>{task.item.title}</strong><small>{task.item.source} · {detail(task.options, task.item.playlistIndex)}</small></span>
        </label></li>)}
        {!visible.length && <li className="detail-text">没有符合条件的任务。</li>}
      </ul>
    </>}
    {screen === 'import' && loaded && <>
      <p className="detail-text task-file-name">{loaded.file.fileName} · {loaded.file.tasks.length} 项任务</p>
      <ul className="task-file-list" aria-label="文件中的任务">
        {loaded.file.tasks.map((task, index) => {
          const row = loaded.preview.rows[index]
          const key = String(index)
          return <li key={key}><label>
            <input type="checkbox" checked={checked.has(key)} disabled={busy || row.duplicate || Boolean(row.reason)}
              onChange={() => toggle(key)} aria-label={task.title} />
            <span>
              <strong>{task.title}</strong><small>{task.source} · {detail(task.options, task.playlistIndex)}</small>
              {task.options.advanced?.formatSelector && <small>格式选择 {task.options.advanced.formatSelector}</small>}
              <small title={row.destination}>{row.destination}</small>
              {(row.duplicate || row.reason) && <small className="task-file-alert">{row.reason || '同样的任务已存在'}</small>}
            </span>
          </label></li>
        })}
      </ul>
      {loaded.preview.checksArchive && <p className="detail-text">下载归档已启用，任务开始时会检查媒体 ID。</p>}
    </>}
    {error && <p className="dialog-error" role="alert">{error}</p>}
    {screen !== 'menu' && <div className="dialog-actions">
      <button type="button" className="secondary-button" disabled={busy} onClick={() => { setError(''); setScreen('menu') }}>返回</button>
      <button type="button" className="primary-button" disabled={busy || (screen === 'export' ? !selected.length : !pending.length)}
        onClick={() => void submit()}>{busy ? '正在处理…' : screen === 'export' ? '导出 ' + selected.length + ' 项…' : '加入 ' + pending.length + ' 项'}</button>
    </div>}
  </Modal>
}
