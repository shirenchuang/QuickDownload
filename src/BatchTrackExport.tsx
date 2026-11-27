import { useState } from 'react'
import { api, message } from './api'
import type { BatchAudioOptions, BatchSubtitleOptions, BatchTrackReceipt, BatchFileProgress, BatchMediaDiscovery, BatchMediaSource, Task } from './api'
import { audioExportFormats, supportsAudioQuality } from './audio-formats'
import { AudioEncodingSelect } from './AudioEncodingSelect'
import type { AudioExportFormat } from './audio-formats'
import { AudioLoudnessSelect } from './AudioLoudnessSelect'
import { BatchMediaSelection } from './BatchMediaSelection'
import { historyJobId } from './history-operation'
import { embeddedSubtitleFormats } from './subtitle-formats'
import { normalizeSubtitleLanguage } from './subtitle-preference'
import { Icon, Modal } from './ui'
import './batch-media.css'

const taskLimit = 100
const modes = [{ id: 'history', label: '下载历史' }, { id: 'local', label: '本地文件' }] as const
const trackKinds = [{ id: 'audio', label: '音轨' }, { id: 'subtitle', label: '内嵌字幕' }] as const
const fileKey = (source: BatchMediaSource) => 'localId' in source ? source.localId : JSON.stringify([source.taskId, source.name])

export default function BatchTrackExport({ tasks, onClose }: { tasks: Task[]; onClose: () => void }) {
  const [kind, setKind] = useState<'audio' | 'subtitle'>('audio')
  const [mode, setMode] = useState<'history' | 'local'>(tasks.length ? 'history' : 'local')
  const [checkedTasks, setCheckedTasks] = useState<ReadonlySet<string>>(() => new Set(tasks.length === 1 ? [tasks[0].id] : []))
  const [checkedFiles, setCheckedFiles] = useState<ReadonlySet<string>>(new Set())
  const [plan, setPlan] = useState<BatchMediaDiscovery>()
  const [planning, setPlanning] = useState(false)
  const [audioOptions, setAudioOptions] = useState<BatchAudioOptions>({ format: 'original', bitrate: 192, tracks: 'default' })
  const [subtitleOptions, setSubtitleOptions] = useState<BatchSubtitleOptions>({ format: 'original', tracks: 'all' })
  const [languageInput, setLanguageInput] = useState('')
  const [job, setJob] = useState<string>()
  const [stopping, setStopping] = useState(false)
  const [progress, setProgress] = useState<BatchFileProgress>()
  const [finished, setFinished] = useState<{ receipt: BatchTrackReceipt; id: string; requested: number }>()
  const [error, setError] = useState('')
  const busy = planning || job !== undefined
  const selectedFiles = plan?.files.filter(file => checkedFiles.has(fileKey(file))) ?? []
  const saved = finished?.receipt.results.flatMap(result => result.files) ?? []
  const failed = finished?.receipt.results.filter(result => result.error) ?? []
  const skipped = finished?.receipt.results.reduce((total, result) => total + (result.skipped ?? 0), 0) ?? 0
  const subtitle = kind === 'subtitle'
  const label = subtitle ? '字幕' : '音轨'
  const options = subtitle ? subtitleOptions : audioOptions
  const codes = languageInput.split(/[，,\s]+/).filter(Boolean).map(normalizeSubtitleLanguage)
  const languagesValid = codes.length <= 6 && codes.every(Boolean) && new Set(codes).size === codes.length

  function clearPlan() {
    setPlan(undefined)
    setFinished(undefined)
    setError('')
  }

  async function prepare() {
    setPlanning(true)
    setError('')
    try {
      const result = mode === 'local' ? await api.pickTrackBatchMedia() :
        await api.prepareHistoryMedia(tasks.filter(task => checkedTasks.has(task.id)).map(task => task.id))
      if (!result) return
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
    if (busy || !selectedFiles.length || (subtitle && !languagesValid)) return
    const id = historyJobId()
    setJob(id)
    setProgress(undefined)
    setError('')
    try {
      const sources = selectedFiles.map(({ name, ...file }) => 'localId' in file ?
        { name, localId: file.localId } : { name, taskId: file.taskId })
      const receipt = subtitle ? await api.exportSubtitleBatch(sources, {
        ...subtitleOptions, languages: codes.filter((code): code is string => code !== null),
      }, id, setProgress) : await api.exportAudioBatch(sources, audioOptions, id, setProgress)
      if (receipt) {
        const completed = new Set(receipt.results.filter(result => result.files.length > 0).map(fileKey))
        setCheckedFiles(previous => new Set([...previous].filter(key => !completed.has(key))))
        setFinished({ receipt, id, requested: sources.length })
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

  return <Modal title="批量导出轨道" className="batch-media-dialog" onClose={onClose} closeDisabled={busy}>
    <div className="batch-media-body">
      <div className="batch-media-modes" role="group" aria-label="导出内容">
        {trackKinds.map(item => <button type="button" className="secondary-button" key={item.id} aria-pressed={item.id === kind}
          disabled={busy} onClick={() => {
            if (kind === item.id) return
            setKind(item.id)
            setFinished(undefined)
            setError('')
          }}>{item.label}</button>)}
      </div>
      <div className="batch-media-modes" role="group" aria-label="媒体来源">
        {modes.map(item => <button type="button" className="secondary-button" key={item.id} aria-pressed={item.id === mode}
          disabled={busy} onClick={() => { if (mode !== item.id) { setMode(item.id); clearPlan() } }}>{item.label}</button>)}
      </div>
      {plan ? <>
        <BatchMediaSelection key="files" entries={plan.files} checked={checkedFiles} onChange={setCheckedFiles} itemKey={fileKey}
          title={file => file.name} detail={file => file.title ?? ''} label={`待导出${label}的媒体文件`} unit="媒体文件"
          empty="没有可用的媒体文件。" limit={plan.limit} busy={busy} />
        {plan.warnings.length > 0 && <details className="batch-media-warnings" open={!plan.files.length}>
          <summary>{plan.warnings.length} 项需要检查</summary>
          <ul>{plan.warnings.map((warning, index) => <li key={index}>{warning}</li>)}</ul>
        </details>}
        {plan.files.length > 0 && <div className="batch-media-options" role="group" aria-label={`${label}导出选项`}>
          <label>导出{label}
            <select aria-label={`导出${label}`} value={options.tracks} disabled={busy} onChange={event => {
              const tracks = event.currentTarget.value === 'all' ? 'all' : 'default'
              if (subtitle) setSubtitleOptions({ ...subtitleOptions, tracks })
              else setAudioOptions({ ...audioOptions, tracks })
            }}>
              <option value="default">每个文件的默认{label}</option>
              <option value="all">每个文件的全部{subtitle ? '可用字幕' : '音轨'}</option>
            </select>
          </label>
          <label>保存格式
            <select aria-label={`${label}保存格式`} value={options.format} disabled={busy} onChange={event => {
              const value = event.currentTarget.value
              if (subtitle) setSubtitleOptions({ ...subtitleOptions, format: value as BatchSubtitleOptions['format'] })
              else setAudioOptions({ ...audioOptions, format: value as AudioExportFormat,
                audioQuality: supportsAudioQuality(value) ? audioOptions.audioQuality : undefined,
                loudness: value === 'original' ? undefined : audioOptions.loudness })
            }}>
              {(subtitle ? embeddedSubtitleFormats : audioExportFormats).map(format => <option key={format.id} value={format.id}>{format.label}</option>)}
            </select>
          </label>
          {!subtitle && <AudioEncodingSelect format={audioOptions.format} encoding={audioOptions} disabled={busy}
            onChange={encoding => setAudioOptions(previous => ({ ...previous, ...encoding }))} />}
          {!subtitle && <AudioLoudnessSelect disabled={busy} value={audioOptions.loudness} onChange={loudness => setAudioOptions({
            ...audioOptions, loudness, format: loudness && audioOptions.format === 'original' ? 'editingWav' : audioOptions.format,
          })} />}
          {subtitle && <label className="batch-media-language-filter">仅导出指定语种（可选）
            <input type="text" value={languageInput} placeholder="例如 zh, en" disabled={busy} spellCheck={false}
              aria-invalid={!languagesValid} onChange={event => setLanguageInput(event.currentTarget.value)} />
          </label>}
        </div>}
        {subtitle && plan.files.length > 0 && !languagesValid && <p className="dialog-error" role="alert">请填写最多 6 种不同的字幕语言代码。</p>}
        {plan.files.length > 0 && <p className="field-hint">{options.tracks === 'default' && '没有可用的默认轨时使用第一条可用轨。'}
          {subtitle && subtitleOptions.format !== 'original' && '图形字幕可按原轨格式保存。'}每个源文件按序号保存到独立文件夹。</p>}
        {!subtitle && audioOptions.loudness && plan.files.length > 0 && <p className="field-hint">先测量每条音轨，再以 48 kHz 重新编码。</p>}
      </> : mode === 'history' ? <BatchMediaSelection key="tasks" entries={tasks} checked={checkedTasks} onChange={setCheckedTasks}
        itemKey={task => task.id} title={task => task.item.title} detail={task => task.item.source} label={`可导出${label}的历史任务`}
        unit="历史任务" empty="当前没有可用的下载成品。可以切换到本地文件。" limit={taskLimit} busy={busy} /> :
        <p className="field-hint">可以一次选择多个录音或视频文件。</p>}
      {job && <div className="batch-media-progress" role="status">
        <p>{progress ? `已处理 ${progress.finished} / ${progress.total} 个文件，${!subtitle && audioOptions.loudness ? '正在测量并导出' : '正在导出'} ${progress.current}` : '正在选择保存目录…'}</p>
        <progress aria-label={`批量${label}导出进度`} max={progress?.total} value={progress?.finished} />
      </div>}
      {finished && !job && <section className="batch-media-result" aria-label={`批量${label}导出结果`}>
        <p role="status">已保存 {saved.length} 条{label}{failed.length > 0 && ` · ${failed.length} 个文件失败`}
          {finished.receipt.cancelled && ` · 已停止，${finished.requested - finished.receipt.results.length} 个文件未处理`}</p>
        {skipped > 0 && <p>略过 {skipped} 条当前格式无法导出的字幕。</p>}
        {saved.length > 0 && <details><summary>查看已保存的文件</summary>
          <ul>{saved.map(file => <li key={file}>{file}</li>)}</ul>
        </details>}
        {failed.length > 0 && <ul>{failed.map(result => <li key={fileKey(result)}>{result.name} · {result.error}</li>)}</ul>}
        {finished.receipt.directory && <button type="button" className="media-link-button" title={finished.receipt.directory}
          onClick={() => void reveal()}><Icon name="folder" tiny />打开导出文件夹</button>}
      </section>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
    </div>
    <div className="dialog-actions">
      {job ? <button type="button" className="secondary-button" disabled={stopping} onClick={() => void stop()}>
        {stopping ? '正在停止…' : '停止本批导出'}</button> : <button type="button" className="secondary-button" disabled={busy} onClick={() => {
        if (!plan) onClose()
        else if (mode === 'local') void prepare()
        else clearPlan()
      }}>{plan ? mode === 'local' ? '重新选择文件' : '返回选择任务' : '取消'}</button>}
      {finished && !selectedFiles.length ? <button type="button" className="primary-button" onClick={onClose}>完成</button> :
        plan ? <button type="button" className="primary-button" disabled={busy || !selectedFiles.length || (subtitle && !languagesValid)} onClick={() => void start()}>
          {selectedFiles.length ? `导出 ${selectedFiles.length} 个文件的${label}` : `导出${label}`}</button> :
          <button type="button" className="primary-button" disabled={busy || (mode === 'history' && !checkedTasks.size)} onClick={() => void prepare()}>
            {planning ? '正在核对…' : mode === 'local' ? '选择音视频文件' : '核对成品'}</button>}
    </div>
  </Modal>
}
