import { isTauri } from '@tauri-apps/api/core'
import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState } from 'react'
import type { ReactNode } from 'react'
import { api, message } from './api'
import type { BatchMediaSource, BatchTranscriptionOutput, BatchTranscriptionProgress, HistorySubtitle, ManualTranscriptionJob, Task } from './api'
import { historyJobId } from './history-operation'
import { TaskPages } from './TaskPages'
import { captionVersionTitles, isAutomaticTranscriptionResumable } from './transcription'
import type { CaptionVersionsView } from './transcription'
import { Icon, Modal } from './ui'
import './batch-media.css'

type Work =
  | { kind: 'transcription'; output: BatchTranscriptionOutput }
  | { kind: 'translation'; skipExisting: boolean; bilingual: boolean; embeddedTrack?: number }
  | { kind: 'savedSubtitleVideo'; source: HistorySubtitle; subtitle: string; video: NonNullable<BatchTranscriptionOutput['video']> }

type Job = {
  id: string
  kind: ManualTranscriptionJob['kind']
  sources: ManualTranscriptionJob['sources']
  state: ManualTranscriptionJob['phase'] | 'starting' | 'stopping'
  versionsInHistory: boolean
  canKeepOriginalLanguage?: boolean
  progress?: BatchTranscriptionProgress
  error: string | null
}

type JobGroup = 'active' | 'attention' | 'finished'
type JobFilter = 'all' | JobGroup
type JobRow = { kind: 'automatic'; task: Task } | { kind: 'manual'; job: Job }
const jobGroupLabels: Record<JobGroup, string> = { active: '进行中', attention: '待继续', finished: '已完成' }
const jobGroupPriority: Record<JobGroup, number> = { active: 2, attention: 1, finished: 3 }

function jobName(sources: BatchMediaSource[]) {
  return sources.length === 1 ? sources[0].name : `${sources.length} 个文件`
}

function manualGroup(job: Job): JobGroup {
  if (isActiveTranscriptionJob(job)) return 'active'
  return job.state === 'finished' ? 'finished' : 'attention'
}

function automaticGroup(task: Task): JobGroup {
  if (isAutomaticTranscriptionResumable(task)) return 'attention'
  return task.automaticTranscription?.kind === 'finished' ? 'finished' : 'active'
}

function jobGroup(row: JobRow) {
  return row.kind === 'automatic' ? automaticGroup(row.task) : manualGroup(row.job)
}

function jobOrder(row: JobRow) {
  const running = row.kind === 'automatic' ? row.task.automaticTranscription?.kind === 'running' : isActiveTranscriptionJob(row.job)
  return running ? 0 : jobGroupPriority[jobGroup(row)]
}

type Background = {
  active: boolean
  start: (sources: BatchMediaSource[], output: BatchTranscriptionOutput) => void
  translate: (sources: HistorySubtitle[], skipExisting: boolean, bilingual: boolean, embeddedTrack?: number) => void
  saveSubtitleVideo: (source: HistorySubtitle, subtitle: string, video: NonNullable<BatchTranscriptionOutput['video']>) => string
  show: () => void
  showAutomatic: (id: string) => void
  showManual: (id: string) => void
  jobs: Job[]
  manualByTask: ReadonlyMap<string, Job>
  hasError: boolean
  automatic: Task[]
}

const BackgroundContext = createContext<Background | null>(null)

export function isActiveTranscriptionJob(job: Pick<Job, 'state'>) {
  return job.state === 'starting' || job.state === 'running' || job.state === 'stopping'
}

const stages: Record<BatchTranscriptionProgress['stage'], string> = {
  inspect: '正在检查文件',
  extract: '正在提取音频',
  extractSubtitle: '正在提取字幕',
  recognize: '正在识别语音',
  translate: '正在翻译成简体中文',
  renderCaptions: '正在生成硬字幕视频',
  save: '正在生成成品',
}

export function useBackgroundTranscription() {
  const context = useContext(BackgroundContext)
  if (!context) throw new Error('语音转写服务未启动')
  return context
}

function CurrentProgress({ progress, stopping = false }: { progress: BatchTranscriptionProgress; stopping?: boolean }) {
  return <>
    <p role="status">{stopping ? '正在停止…' : stages[progress.stage]} · 已处理 {progress.finished} / {progress.total} 个文件</p>
    {progress.total > 1 && <p className="field-hint">{progress.current}</p>}
    <div className="transcription-job-progress">
      <progress aria-label="当前阶段进度" max={100} value={progress.percent} />
      {progress.percent != null && <span>{progress.percent}%</span>}
    </div>
  </>
}

export function BackgroundTranscriptionProvider({ children, tasks, onOpenOutput, onAutomaticChanged }: {
  children: ReactNode; tasks: Task[]; onOpenOutput: (view: { id: string; captionView?: CaptionVersionsView }) => void
  onAutomaticChanged: () => Promise<void>
}) {
  const [saved, setSaved] = useState<ManualTranscriptionJob[]>([])
  const [attempt, setAttempt] = useState<Job>()
  const [open, setOpen] = useState(false)
  const [focus, setFocus] = useState<{ kind: 'automatic' | 'manual'; id: string }>()
  const [query, setQuery] = useState('')
  const [filter, setFilter] = useState<JobFilter>('all')
  const [updatingAutomatic, setUpdatingAutomatic] = useState<string>()
  const [automaticError, setAutomaticError] = useState('')
  const [jobError, setJobError] = useState<{ text: string; historyId?: string }>()
  const [choosingLocal, setChoosingLocal] = useState<{ jobId: string; localId: string }>()
  const activeId = useRef<string | undefined>(undefined)
  const refreshNumber = useRef(0)
  const searchInput = useRef<HTMLInputElement>(null)
  const automatic = tasks.filter(task => task.options.afterDownloadTranscription)
  const runningAutomatic = automatic.find(task => task.automaticTranscription?.kind === 'running')
  const jobs = useMemo<Job[]>(() => {
    const records = saved.map<Job>(job => ({ ...job, state: job.phase }))
    if (!attempt) return records
    const record = records.find(job => job.id === attempt.id)
    return [{ ...attempt, sources: record?.sources ?? attempt.sources }, ...records.filter(job => job.id !== attempt.id)]
  }, [saved, attempt])
  const manualByTask = useMemo(() => {
    const index = new Map<string, Job>()
    for (const job of jobs) {
      if (job.state === 'finished') continue
      const active = isActiveTranscriptionJob(job)
      for (const source of job.sources) {
        if (!('taskId' in source) || source.files.length) continue
        const current = index.get(source.taskId)
        if (!current || (active && !isActiveTranscriptionJob(current))) index.set(source.taskId, job)
      }
    }
    return index
  }, [jobs])
  const savedRunning = saved.some(job => job.phase === 'running')

  const refresh = useCallback(async () => {
    if (!isTauri()) return
    const current = ++refreshNumber.current
    try {
      const records = await api.listManualTranscriptionJobs()
      if (current === refreshNumber.current) setSaved(records)
      return records
    } catch (failure) {
      if (current === refreshNumber.current) setJobError({ text: message(failure) })
    }
  }, [])

  useEffect(() => { void refresh() }, [refresh])
  useEffect(() => { if (open && !focus) searchInput.current?.focus() }, [open, focus])
  useEffect(() => {
    if (!open && !savedRunning) return
    const timer = window.setInterval(() => void refresh(), 2000)
    return () => window.clearInterval(timer)
  }, [open, savedRunning, refresh])

  function start(sources: BatchMediaSource[], output: BatchTranscriptionOutput) {
    launch(sources, { kind: 'transcription', output })
  }

  function translate(sources: HistorySubtitle[], skipExisting: boolean, bilingual: boolean, embeddedTrack?: number) {
    launch(sources, { kind: 'translation', skipExisting, bilingual, embeddedTrack })
  }

  function saveSubtitleVideo(source: HistorySubtitle, subtitle: string, video: NonNullable<BatchTranscriptionOutput['video']>) {
    return launch([source], { kind: 'savedSubtitleVideo', source, subtitle, video })
  }

  function launch(sources: BatchMediaSource[], work: Work) {
    const id = historyJobId()
    const job: Job = { id, sources: sources.map(source => ({ ...source, files: [], error: null })), kind: work.kind,
      state: 'starting', versionsInHistory: true, error: null }
    track(job, update => {
      switch (work.kind) {
        case 'transcription': return api.transcribeHistoryBatch(sources, work.output, id, update)
        case 'translation': return api.translateHistorySubtitles(sources.filter((source): source is HistorySubtitle => 'taskId' in source),
          work.skipExisting, work.bilingual, work.embeddedTrack, id, update)
        case 'savedSubtitleVideo': return api.saveTranscriptionSubtitleVideo(work.source, work.subtitle, work.video, id, update)
      }
    })
    return id
  }

  function track(job: Job, run: (update: (progress: BatchTranscriptionProgress) => void) => Promise<unknown>) {
    if (activeId.current || savedRunning || runningAutomatic) throw new Error('已有字幕或转写任务正在处理。')
    activeId.current = job.id
    setJobError(undefined)
    setAttempt(job)
    void (async () => {
      let error: string | undefined
      try {
        await run(progress => {
          setAttempt(current => current?.id === job.id ? {
            ...current, progress, state: current.state === 'stopping' ? 'stopping' : 'running',
          } : current)
        })
      } catch (failure) {
        error = message(failure)
      } finally {
        const records = await refresh()
        if (error && !records?.some(record => record.id === job.id && record.error === error)) setJobError({ text: error })
        if (activeId.current === job.id) {
          activeId.current = undefined
          setAttempt(undefined)
        }
      }
    })()
  }

  async function stop(job: Job) {
    if (job.state !== 'running') return
    setAttempt(current => current?.id === job.id ? { ...current, state: 'stopping' } : current)
    try {
      await api.cancelHistoryOperation(job.id)
    } catch (failure) {
      setJobError({ text: message(failure) })
      setAttempt(current => current?.id === job.id ? { ...current, state: 'running' } : current)
    }
  }

  async function reveal(job: Job, sourceIndex: number, fileIndex: number) {
    setJobError(undefined)
    try {
      await api.revealManualTranscriptionFile(job.id, sourceIndex, fileIndex)
    } catch (failure) {
      const source = job.sources[sourceIndex]
      setJobError({ text: message(failure), historyId: 'taskId' in source ? source.taskId : undefined })
    }
  }

  async function replaceLocal(jobId: string, localId: string) {
    if (choosingLocal) return
    setChoosingLocal({ jobId, localId })
    setJobError(undefined)
    try {
      if (await api.replaceLocalManualTranscriptionSource(jobId, localId)) await refresh()
    } catch (failure) {
      setJobError({ text: message(failure) })
    } finally {
      setChoosingLocal(undefined)
    }
  }

  async function remove(jobId: string) {
    setJobError(undefined)
    try {
      await api.removeManualTranscriptionJob(jobId)
      await refresh()
    } catch (failure) {
      setJobError({ text: message(failure) })
    }
  }

  function retry(job: Job, originalLanguage = false) {
    try {
      track({ ...job, error: null, state: 'starting' },
        update => api.resumeManualTranscriptionJob(job.id, update, originalLanguage))
    } catch (failure) {
      setJobError({ text: message(failure) })
    }
  }

  async function updateAutomatic(id: string, action: 'stop' | 'resume' | 'original') {
    setAutomaticError('')
    setUpdatingAutomatic(id)
    try {
      await (action === 'stop' ? api.cancelAutomaticTranscription(id) : api.resumeAutomaticTranscription(id, action === 'original'))
      await onAutomaticChanged()
    } catch (failure) {
      setAutomaticError(message(failure))
    } finally {
      setUpdatingAutomatic(undefined)
    }
  }

  const active = Boolean(runningAutomatic) || jobs.some(isActiveTranscriptionJob)
  const history = new Map(open ? tasks.filter(task => task.status === 'done').map(task => [task.id, task.item.title]) : [])
  const rows: JobRow[] = open ? [
    ...jobs.map(job => ({ kind: 'manual' as const, job })),
    ...automatic.map(task => ({ kind: 'automatic' as const, task })).reverse(),
  ] : []
  const counts = { active: 0, attention: 0, finished: 0 }
  const search = query.trim().normalize('NFKC').toLocaleLowerCase()
  const matchesText = (value?: string) => value?.normalize('NFKC').toLocaleLowerCase().includes(search)
  const visible = rows.filter(row => {
    if (focus) return row.kind === focus.kind && (row.kind === 'automatic' ? row.task.id : row.job.id) === focus.id
    const group = jobGroup(row)
    counts[group]++
    if (filter !== 'all' && group !== filter) return false
    if (!search) return true
    if (row.kind === 'automatic') return matchesText(row.task.item.title) ||
      row.task.mediaFiles?.some(matchesText) || row.task.audioFiles?.some(matchesText) || row.task.transcriptionFiles?.some(matchesText)
    return row.job.sources.some(source => matchesText(source.name) || source.files.some(matchesText) ||
      ('taskId' in source && matchesText(history.get(source.taskId))))
  }).sort((left, right) => jobOrder(left) - jobOrder(right))
  function openOutput(id: string, captionView?: CaptionVersionsView) {
    setOpen(false)
    setJobError(undefined)
    onOpenOutput({ id, captionView })
  }
  function showAutomatic(id: string) {
    setFocus({ kind: 'automatic', id })
    setAutomaticError('')
    setOpen(true)
  }
  function showManual(id: string) {
    setFocus({ kind: 'manual', id })
    setAutomaticError('')
    setJobError(undefined)
    setOpen(true)
    void refresh()
  }
  function show() {
    setFocus(undefined)
    setQuery('')
    setFilter('all')
    setAutomaticError('')
    setOpen(true)
    void refresh()
  }
  function renderAutomatic(task: Task) {
    const state = task.automaticTranscription
    const progress = task.automaticTranscriptionProgress
    const running = state?.kind === 'running'
    return <article className="transcription-job" key={'automatic:' + task.id}>
      <h3>{task.item.title}</h3>
      {!state && <p role="status">{task.status === 'done' ? '已下载，等待转写' : '等待下载完成'}</p>}
      {running && (progress ? <CurrentProgress progress={progress} /> : <p role="status">正在准备转写…</p>)}
      {state?.kind === 'finished' && <p role="status">转写完成</p>}
      {state?.kind === 'cancelled' && <p role="status">已停止自动转写</p>}
      {state?.kind === 'interrupted' && <p role="status">转写已中断</p>}
      {state?.kind === 'failed' && <p className="dialog-error" role="alert">{state.error}</p>}
      {!!task.transcriptionFiles?.length && <button type="button" className="secondary-button"
        aria-label={'查看转写版本 ' + task.item.title} onClick={() => openOutput(task.id, 'transcription')}>查看转写版本</button>}
      {(!state || running) && <button type="button" className="media-link-button" disabled={Boolean(updatingAutomatic)}
        onClick={() => void updateAutomatic(task.id, 'stop')}>{running ? '停止转写' : '取消自动转写'}</button>}
      {isAutomaticTranscriptionResumable(task) && <div className="transcription-job-result">
        <button type="button" className="secondary-button" disabled={Boolean(updatingAutomatic)}
          onClick={() => void updateAutomatic(task.id, 'resume')}>{task.status === 'done' ? '继续转写' : '恢复下载后转写'}</button>
        {task.status === 'done' && task.options.afterDownloadTranscription?.translateToChinese &&
          <button type="button" className="media-link-button" disabled={Boolean(updatingAutomatic)}
            onClick={() => void updateAutomatic(task.id, 'original')}>保留原声继续</button>}
      </div>}
    </article>
  }

  function renderManual(job: Job) {
    const subtitleVideo = job.kind === 'savedSubtitleVideo'
    const captionView = job.kind === 'translation' ? 'translation' : 'transcription'
    const viewVersions = '查看' + captionVersionTitles[captionView]
    const outputs = job.sources.flatMap((source, sourceIndex) => {
      const taskId = job.versionsInHistory && 'taskId' in source && history.has(source.taskId) ? source.taskId : undefined
      return source.files.map((name, fileIndex) => ({ name, sourceIndex, fileIndex, taskId }))
    })
    const versionTasks = [...new Set(outputs.flatMap(file => file.taskId ? [file.taskId] : []))]
    const failures = job.sources.filter(source => source.error)
    const completed = job.sources.filter(source => source.files.length).length
    const remaining = job.sources.length - completed
    const progress = job.progress
    const verb = subtitleVideo ? '生成字幕视频' : job.kind === 'translation' ? '翻译' : '转写'
    const working = isActiveTranscriptionJob(job)
    const result = job.state === 'finished' ? '已完成' : job.state === 'stopped' ? '已停止' :
      job.state === 'interrupted' ? '应用关闭前已中断' : '有文件待处理'
    return <article className="transcription-job" key={'manual:' + job.id}>
      <h3>{jobName(job.sources)}</h3>
      {job.state === 'starting' && <p role="status">正在准备{verb}…</p>}
      {job.state === 'running' && !progress && <p role="status">正在{verb} · 已保存 {completed} / {job.sources.length} 个文件</p>}
      {progress && (job.state === 'running' || job.state === 'stopping') &&
        <CurrentProgress progress={progress} stopping={job.state === 'stopping'} />}
      {job.state === 'running' && <button type="button" className="media-link-button" onClick={() => void stop(job)}>停止{verb}</button>}
      {!working && <div className="transcription-job-result">
        <p role="status">{result} · 已保存 {completed} / {job.sources.length} 个文件{remaining > 0 && ` · 剩余 ${remaining} 个`}</p>
        {versionTasks.length === 1 && <button type="button" className="secondary-button"
          onClick={() => openOutput(versionTasks[0], captionView)}>{viewVersions}</button>}
      </div>}
      {outputs.length > 0 && <details>
        <summary>查看生成的文件</summary>
        <ul>{outputs.map(file => <li key={`${file.sourceIndex}:${file.fileIndex}`}>
          <span>{file.name}</span>
          <button type="button" className="media-link-button" aria-label={'定位 ' + file.name}
            onClick={() => void reveal(job, file.sourceIndex, file.fileIndex)}>定位</button>
          {versionTasks.length > 1 && file.taskId && <button type="button" className="media-link-button"
            aria-label={viewVersions + ' ' + file.name} onClick={() => openOutput(file.taskId!, captionView)}>{viewVersions}</button>}
        </li>)}</ul>
      </details>}
      {!working && remaining > 0 && <details open={focus?.kind === 'manual' || undefined}>
        <summary>查看待处理文件{failures.length > 0 && ` · ${failures.length} 项失败`}</summary>
        <ul>{job.sources.map((source, index) => source.files.length ? null :
          <li key={index}>
            <span>{source.name}{source.error && ` · ${source.error}`}</span>
            {'localId' in source && <button type="button" className="media-link-button" disabled={Boolean(choosingLocal)}
              aria-label={'重新选择文件 ' + source.name} onClick={() => void replaceLocal(job.id, source.localId)}>
              {choosingLocal?.jobId === job.id && choosingLocal.localId === source.localId ? '正在选择…' : '重新选择文件'}
            </button>}
            {'taskId' in source && source.error && history.has(source.taskId) &&
              <button type="button" className="media-link-button" aria-label={'查看原成品 ' + source.name}
                onClick={() => openOutput(source.taskId)}>查看原成品</button>}
          </li>)}</ul>
      </details>}
      {job.error && !working && <p className="dialog-error" role="alert">{job.error}</p>}
      {!working && <div className="transcription-job-result">
        {remaining > 0 && <button type="button" className="secondary-button" disabled={active || Boolean(choosingLocal)}
          onClick={() => retry(job)}>{subtitleVideo ? '继续生成字幕视频' : `继续${verb}剩余文件`}</button>}
        {remaining > 0 && job.canKeepOriginalLanguage && <button type="button" className="media-link-button"
          disabled={active || Boolean(choosingLocal)} onClick={() => retry(job, true)}>保留原声继续</button>}
        <button type="button" className="media-link-button" title="移除任务记录，保留已生成的文件" disabled={Boolean(choosingLocal)}
          onClick={() => void remove(job.id)}>移除记录</button>
      </div>}
    </article>
  }

  return <BackgroundContext.Provider value={{ active, start, translate, saveSubtitleVideo, show, showAutomatic, showManual, jobs,
    manualByTask, automatic, hasError: !!jobError }}>
    {children}
    {open && <Modal title="转写与翻译任务" className="batch-media-dialog" onClose={() => setOpen(false)} closeDisabled={Boolean(choosingLocal)}>
      {!focus && rows.length > 0 && <div className="transcription-job-toolbar">
        <label className="task-search">
          <Icon name="search" tiny />
          <input ref={searchInput} type="search" aria-label="搜索标题或文件名" placeholder="搜索标题或文件名"
            data-autofocus value={query} onChange={event => setQuery(event.currentTarget.value)} />
        </label>
        <label>任务状态
          <select value={filter} onChange={event => setFilter(event.currentTarget.value as JobFilter)}>
            <option value="all">全部 · {rows.length}</option>
            {Object.entries(jobGroupLabels).map(([group, label]) => <option key={group} value={group}>
              {label} · {counts[group as JobGroup]}
            </option>)}
          </select>
        </label>
      </div>}
      <div className="batch-media-body transcription-jobs">
        {focus && <button type="button" className="media-link-button" onClick={show}>查看全部转写与翻译任务</button>}
        {automaticError && <p className="dialog-error" role="alert">{automaticError}</p>}
        {focus?.kind !== 'automatic' && jobError && <div className="transcription-job-result">
          <p className="dialog-error" role="alert">{jobError.text}</p>
          {jobError.historyId && history.has(jobError.historyId) && <button type="button" className="secondary-button"
            onClick={() => openOutput(jobError.historyId!)}>查看原成品</button>}
        </div>}
        <TaskPages key={focus ? focus.kind + ':' + focus.id : filter + ':' + search} tasks={visible} pageSize={12}
          label="转写与翻译记录" listClassName="transcription-job-list"
          empty={focus ? '找不到这项任务记录。' : rows.length ? '没有匹配的任务。' : '提交转写或翻译后，可以在这里查看进度和文件。'}
          renderTask={row => row.kind === 'automatic' ? renderAutomatic(row.task) : renderManual(row.job)} />
      </div>
    </Modal>}
  </BackgroundContext.Provider>
}

export function TranscriptionStatus() {
  const { active, automatic, jobs, show, hasError } = useBackgroundTranscription()
  const running = automatic.find(task => task.automaticTranscription?.kind === 'running')
  const pending = automatic.filter(task => !task.automaticTranscription && task.status === 'done').length
  const latest = jobs.find(isActiveTranscriptionJob) ?? jobs[0]
  const progress = running?.automaticTranscriptionProgress ?? latest?.progress
  const verb = !running && latest?.kind === 'translation' ? '翻译' : '转写'
  const subtitleVideo = !running && latest?.kind === 'savedSubtitleVideo'
  const label = active ? (progress && (running || latest?.state === 'running') ?
    `${progress.stage === 'renderCaptions' ? '硬字幕' : subtitleVideo ? '字幕视频' : verb} · ${progress.finished}/${progress.total}${progress.percent == null ? '' : ` · ${progress.percent}%`}` :
    (latest?.state === 'stopping' ? '正在停止' : '正在准备') + (subtitleVideo ? '字幕视频' : verb)) :
    pending ? `等待转写 · ${pending} 项` :
    hasError || automatic.some(isAutomaticTranscriptionResumable) || jobs.some(job => manualGroup(job) === 'attention') ? '转写或翻译待处理' :
      latest?.state === 'finished' ? (subtitleVideo ? '字幕视频' : verb) + '已完成' : '转写与翻译任务'
  return <button className="media-link-button transcription-status" type="button" aria-haspopup="dialog" onClick={show}>
    <Icon name="subs" tiny />{label}
  </button>
}
