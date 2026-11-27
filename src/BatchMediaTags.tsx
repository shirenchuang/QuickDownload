import { useId, useState } from 'react'
import { api, message } from './api'
import type { BatchFileProgress, BatchMediaDiscovery, BatchMediaSource, BatchTagPosition, BatchTagReceipt, Task } from './api'
import { BatchMediaSelection } from './BatchMediaSelection'
import { historyJobId } from './history-operation'
import { mediaTagFields, mediaTagsError } from './media-tags'
import type { MediaTag, MediaTags } from './media-tags'
import { Icon, Modal } from './ui'
import './batch-media.css'
import './batch-media-tags.css'

type FileEntry = BatchMediaDiscovery['files'][number]
type Field = Exclude<MediaTag, 'track'>
type Edit = { kind: 'set' | 'remove'; value: string }
type Planned = { source: BatchMediaSource; position: BatchTagPosition }
type Outcome = BatchTagReceipt['results'][number]
type Finished = {
  files: Planned[]
  tags: MediaTags
  results: Map<number, Outcome>
  location?: { id: string; path: string }
  cancelled: boolean
}

const taskLimit = 100
const fileKey = (file: BatchMediaSource) => 'localId' in file ? file.localId : JSON.stringify([file.taskId, file.name])
const byName = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' })
const fields = mediaTagFields.filter(field => field.id !== 'track')

export default function BatchMediaTags({ tasks, onClose }: { tasks: Task[]; onClose: () => void }) {
  const [mode, setMode] = useState<'history' | 'local'>(tasks.length ? 'history' : 'local')
  const [checkedTasks, setCheckedTasks] = useState<ReadonlySet<string>>(() => new Set(tasks.length === 1 ? [tasks[0].id] : []))
  const [checkedFiles, setCheckedFiles] = useState<ReadonlySet<string>>(new Set())
  const [plan, setPlan] = useState<BatchMediaDiscovery>()
  const [edits, setEdits] = useState<Partial<Record<Field, Edit>>>({})
  const [numbering, setNumbering] = useState<'keep' | 'sequence' | 'remove'>('keep')
  const [firstNumber, setFirstNumber] = useState('1')
  const [planning, setPlanning] = useState(false)
  const [job, setJob] = useState<string>()
  const [stopping, setStopping] = useState(false)
  const [opening, setOpening] = useState(false)
  const [progress, setProgress] = useState<BatchFileProgress>()
  const [finished, setFinished] = useState<Finished>()
  const [error, setError] = useState('')
  const fieldId = useId()
  const busy = planning || job !== undefined || opening
  const selectedTasks = tasks.filter(task => checkedTasks.has(task.id))
  const selectedFiles = plan?.files.filter(file => checkedFiles.has(fileKey(file))) ?? []
  const first = Number(firstNumber)
  const sequence = numbering === 'sequence'
  const validSequence = !sequence || (/^[0-9]+$/.test(firstNumber) && first > 0 && first <= 65535 &&
    first + selectedFiles.length - 1 <= 65535)
  const tags: MediaTags = {}
  for (const { id } of fields) {
    const edit = edits[id]
    if (edit) tags[id] = edit.kind === 'remove' ? '' : edit.value
  }
  if (numbering === 'remove') tags.track = ''
  const invalid = mediaTagsError(tags) || (!validSequence ? '编号须在 1 到 65535 之间。请调整起始编号或文件数量。' : '') ||
    (Object.values(edits).some(edit => edit?.kind === 'set' && !edit.value.trim()) ? '请填写要设置的标签值。' : '') ||
    (tags.albumArtist !== undefined && selectedFiles.some(file => /\.wav$/i.test(file.name)) ?
      'WAV 文件暂不支持专辑作者。可保留此标签，或取消勾选 WAV 文件。' : '')
  const changed = sequence || Object.keys(tags).length > 0
  const saved = finished ? [...finished.results.values()].filter(row => row.output).length : 0
  const pending = finished?.files.filter(file => !finished.results.get(file.position.number)?.output) ?? []
  const failed = finished ? [...finished.results.values()].filter(row => row.error).length : 0
  const initialItem = selectedTasks[0]?.item
  const episodeIndexes = new Map(selectedTasks.filter(({ item }) => initialItem?.playlistTitle &&
    item.playlistTitle === initialItem.playlistTitle && item.source === initialItem.source)
    .map(({ id, item }) => [id, item.sourceIndex ?? item.playlistIndex]))
  const episodeIndex = (file: FileEntry) => 'taskId' in file ? episodeIndexes.get(file.taskId) : undefined
  const canSortEpisodes = selectedFiles.length > 1 && selectedFiles.every(file => episodeIndex(file) != null)

  async function prepare() {
    setPlanning(true)
    setError('')
    try {
      const next = mode === 'local' ? await api.pickBatchTagMedia() :
        await api.prepareBatchMediaTags(selectedTasks.map(task => task.id))
      if (!next) return
      const files = [...next.files].sort((left, right) => byName.compare(left.name, right.name))
      setPlan({ ...next, files })
      setCheckedFiles(new Set(files.slice(0, next.limit).map(fileKey)))
    } catch (failure) {
      setError(message(failure))
    } finally {
      setPlanning(false)
    }
  }

  function changeMode(next: 'history' | 'local') {
    setMode(next)
    setPlan(undefined)
    setError('')
  }

  function sort(byEpisode: boolean) {
    if (!plan) return
    const files = [...plan.files].sort((left, right) => {
      const a = episodeIndex(left)
      const b = episodeIndex(right)
      if (byEpisode && a != null && b != null && a !== b) return a - b
      if (byEpisode && (a == null) !== (b == null)) return a == null ? 1 : -1
      return byName.compare(left.name, right.name)
    })
    setPlan({ ...plan, files })
  }

  function move(index: number, delta: -1 | 1) {
    if (!plan) return
    const files = [...plan.files]
    const a = files.indexOf(selectedFiles[index])
    const b = files.indexOf(selectedFiles[index + delta])
    if (a < 0 || b < 0) return
    files[a] = selectedFiles[index + delta]
    files[b] = selectedFiles[index]
    setPlan({ ...plan, files })
  }

  async function save(retry: boolean) {
    if (busy || (retry ? !finished || !pending.length : !changed || Boolean(invalid) || !selectedFiles.length)) return
    const previous = retry ? finished : undefined
    const files: Planned[] = previous?.files ?? selectedFiles.map((file, index) => ({
      source: 'localId' in file ? { localId: file.localId, name: file.name } : { taskId: file.taskId, name: file.name },
      position: { number: index + 1, track: sequence ? first + index : undefined },
    }))
    const selection = previous ? pending : files
    const activeTags = previous?.tags ?? tags
    const id = historyJobId()
    setJob(id)
    setError('')
    setProgress(undefined)
    try {
      const receipt = await api.exportBatchMediaTags(selection.map(file => file.source),
        selection.map(file => file.position), activeTags, id, previous?.location?.id, setProgress)
      if (!receipt) return
      const results = new Map(previous?.results)
      for (const result of receipt.results) results.set(result.position, result)
      const location = receipt.directory ? { id, path: receipt.directory } : previous?.location
      setFinished({ files, tags: activeTags, results, location, cancelled: receipt.cancelled })
    } catch (failure) {
      setError(message(failure))
    } finally {
      setJob(undefined)
    }
  }

  async function stop() {
    if (!job || stopping) return
    setStopping(true)
    try {
      await api.cancelHistoryOperation(job)
    } catch (failure) {
      setError(message(failure))
    } finally {
      setStopping(false)
    }
  }

  async function reveal() {
    if (!finished?.location || busy) return
    setOpening(true)
    setError('')
    try {
      await api.revealHistoryTrackExport(finished.location.id)
    } catch (failure) {
      setError(message(failure))
    } finally {
      setOpening(false)
    }
  }

  function field({ id, label }: typeof fields[number]) {
    const value = edits[id]
    const inputId = `${fieldId}-${id}`
    return <div className="batch-tag-field" key={id}>
      <label htmlFor={inputId}>{label}</label>
      <select id={inputId} value={value?.kind ?? 'keep'} onChange={event => {
        const kind = event.currentTarget.value
        setEdits(current => ({ ...current, [id]: kind === 'set' || kind === 'remove' ?
          { kind, value: current[id]?.value ?? '' } : undefined }))
      }}>
        <option value="keep">保留</option>
        <option value="set">设置</option>
        <option value="remove">移除标签</option>
      </select>
      {value?.kind === 'set' && <input aria-label={label + '新值'} value={value.value} type="text"
        inputMode={id === 'date' ? 'numeric' : 'text'} placeholder={id === 'date' ? '如 2026' : '输入新值'}
        onChange={event => setEdits({ ...edits, [id]: { kind: 'set', value: event.currentTarget.value } })} />}
    </div>
  }

  return <Modal title="批量编辑标签" className="batch-media-dialog batch-tag-dialog" onClose={onClose} closeDisabled={busy}>
    <div className="batch-media-body">
      {finished ? <>
        <div className="batch-media-result">
          <p role="status"><strong>{finished.cancelled ? '已停止保存，' : ''}已保存 {saved} / {finished.files.length} 个标签副本</strong>
            {failed > 0 && ` · ${failed} 个失败`}</p>
          {finished.location && <p className="field-hint" title={finished.location.path}>{finished.location.path}</p>}
          <ul className="batch-tag-results" aria-label="标签副本结果">
            {finished.files.map(({ source, position }) => {
              const row = finished.results.get(position.number)
              return <li key={position.number}>
                <strong>{row?.output ?? source.name}</strong>{position.track && <span>曲目 {position.track}</span>}
                <small>{row?.error ?? (row?.output ? '已保存' : '尚未处理')}</small>
              </li>
            })}
          </ul>
        </div>
      </> : <>
        {!plan && <div className="batch-media-modes" role="group" aria-label="文件来源">
          <button type="button" className="secondary-button" aria-pressed={mode === 'history'} disabled={busy}
            onClick={() => changeMode('history')}>下载历史</button>
          <button type="button" className="secondary-button" aria-pressed={mode === 'local'} disabled={busy}
            onClick={() => changeMode('local')}>本地文件</button>
        </div>}
        {!plan && mode === 'history' && <BatchMediaSelection key="tasks" entries={tasks} checked={checkedTasks} onChange={setCheckedTasks}
          itemKey={task => task.id} title={task => task.item.title} detail={task => task.item.playlistTitle || task.item.source}
          label="可编辑标签的历史下载" unit="历史任务" empty="当前范围没有音视频成品。也可以选择本地文件。"
          limit={taskLimit} busy={busy} />}
        {!plan && mode === 'local' && <p className="field-hint">选择电脑上的一个或多个音视频文件，可统一专辑、作者和曲目编号。</p>}
        {plan && <>
          {plan.files.length > 0 && <>
            <div className="batch-tag-order">
              <h3>标签副本顺序</h3>
              {plan.files.length > 1 && <button type="button" className="media-link-button" disabled={busy} onClick={() => sort(false)}>按文件名排序</button>}
              {canSortEpisodes && <button type="button" className="media-link-button" disabled={busy} onClick={() => sort(true)}>按选集编号排序</button>}
            </div>
            <BatchMediaSelection key="files" entries={plan.files} checked={checkedFiles} onChange={setCheckedFiles}
              itemKey={fileKey} title={file => file.name} detail={file => file.title ?? ''}
              label="待编辑标签的文件" unit="文件" empty="没有可用的音视频文件。" limit={plan.limit} busy={busy}
              actions={file => {
                const index = selectedFiles.indexOf(file)
                if (index < 0) return null
                return <div className="batch-tag-move">
                  <span>{sequence && validSequence ? `曲目 ${first + index}` : index + 1}</span>
                  <button type="button" className="icon-button batch-tag-up" aria-label={'上移 ' + file.name}
                    disabled={busy || index === 0} onClick={() => move(index, -1)}><Icon name="arrow" tiny /></button>
                  <button type="button" className="icon-button batch-tag-down" aria-label={'下移 ' + file.name}
                    disabled={busy || index === selectedFiles.length - 1} onClick={() => move(index, 1)}><Icon name="arrow" tiny /></button>
                </div>
              }} />
            <fieldset className="batch-tag-fields" disabled={busy || !selectedFiles.length}>
              <legend>应用到勾选文件</legend>
              {fields.filter(({ id }) => id === 'artist' || id === 'album').map(field)}
              <div className="batch-tag-field">
                <label htmlFor={fieldId + '-track'}>曲目编号</label>
                <select id={fieldId + '-track'} value={numbering}
                  onChange={event => setNumbering(event.currentTarget.value as typeof numbering)}>
                  <option value="keep">保留</option>
                  <option value="sequence">按顺序编号</option>
                  <option value="remove">移除标签</option>
                </select>
                {sequence && <label className="batch-tag-start">起始编号
                  <input type="text" inputMode="numeric" value={firstNumber} aria-invalid={!validSequence}
                    onChange={event => setFirstNumber(event.currentTarget.value)} /></label>}
              </div>
              <details>
                <summary>更多标签</summary>
                {fields.filter(({ id }) => id !== 'artist' && id !== 'album').map(field)}
              </details>
            </fieldset>
            <p className="field-hint">副本按上方顺序保存到一个新文件夹，保留源文件和原编码轨道。</p>
          </>}
          {plan.warnings.length > 0 && <details className="batch-media-warnings" open>
            <summary>{plan.warnings.length} 项需要检查</summary>
            <ul>{plan.warnings.map((warning, index) => <li key={index}>{warning}</li>)}</ul>
          </details>}
        </>}
        {plan && !finished && invalid && <p className="dialog-error" role="alert">{invalid}</p>}
      </>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
    </div>
    {job && <div className="batch-media-progress" role="status">
      <p>{progress ? `已处理 ${progress.finished} / ${progress.total} 个文件，正在保存 ${progress.current}` :
        finished?.location ? '正在继续保存…' : '正在选择保存目录…'}</p>
      <progress aria-label="标签副本保存进度" max={progress?.total} value={progress?.finished} />
    </div>}
    <div className="dialog-actions">
      {job ? <button type="button" className="secondary-button" disabled={stopping}
        onClick={() => void stop()}>{stopping ? '正在停止…' : '停止保存'}</button> : finished ? <>
        <button type="button" className="secondary-button" disabled={busy} onClick={onClose}>完成</button>
        {pending.length > 0 && <button type="button" className="secondary-button" disabled={busy}
          onClick={() => void save(true)}>重试未保存文件</button>}
        {finished.location && <button type="button" className="primary-button" disabled={busy} onClick={() => void reveal()}>
          <Icon name="folder" tiny />打开标签副本文件夹</button>}
      </> : <>
        <button type="button" className="secondary-button" disabled={busy} onClick={plan ? () => {
          setPlan(undefined)
          setError('')
        } : onClose}>{plan ? '返回选择文件' : '取消'}</button>
        {plan ? <button type="button" className="primary-button" disabled={busy || !selectedFiles.length || !changed || Boolean(invalid)}
          onClick={() => void save(false)}><Icon name="tray" tiny />另存 {selectedFiles.length} 个标签副本</button> :
          <button type="button" className="primary-button" disabled={busy || (mode === 'history' && !selectedTasks.length)}
            onClick={() => void prepare()}>{busy ? '正在核对…' : mode === 'history' ? '核对成品文件' : '选择本地文件'}</button>}
      </>}
    </div>
  </Modal>
}
