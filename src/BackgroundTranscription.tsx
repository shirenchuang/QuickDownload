import { createContext, useContext, useRef, useState } from 'react'
import type { ReactNode } from 'react'
import { api, message } from './api'
import type { BatchMediaSource, BatchTranscriptionOutput, BatchTranscriptionProgress, BatchTranscriptionReceipt, HistorySubtitle, Task } from './api'
import { historyJobId } from './history-operation'
import { Icon, Modal } from './ui'
import './batch-media.css'

type Work =
  | { kind: 'transcription'; output: BatchTranscriptionOutput }
  | { kind: 'translation'; skipExisting: boolean }

type Job = {
  id: string
  name: string
  total: number
  sources: BatchMediaSource[]
  work: Work
  state: 'starting' | 'running' | 'stopping' | 'finished' | 'failed'
  retryStarted?: boolean
  progress?: BatchTranscriptionProgress
  receipt?: BatchTranscriptionReceipt
  error?: string
}

type Background = {
  active: boolean
  start: (sources: BatchMediaSource[], output: BatchTranscriptionOutput) => void
  translate: (sources: HistorySubtitle[], skipExisting: boolean) => void
  show: () => void
  showAutomatic: (id: string) => void
  jobs: Job[]
  automatic: Task[]
}

const BackgroundContext = createContext<Background | null>(null)

export function isActiveTranscriptionJob(job: Pick<Job, 'state'>) {
  return job.state === 'starting' || job.state === 'running' || job.state === 'stopping'
}

function sourceKey(source: BatchMediaSource) {
  return JSON.stringify('taskId' in source ? ['task', source.taskId, source.name] : ['local', source.localId, source.name])
}

const stages: Record<BatchTranscriptionProgress['stage'], string> = {
  inspect: '正在检查文件',
  extract: '正在提取音频',
  recognize: '正在识别语音',
  translate: '正在翻译成简体中文',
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

export function BackgroundTranscriptionProvider({ children, tasks, onOpenVersions }: {
  children: ReactNode; tasks: Task[]; onOpenVersions: (id: string) => void
}) {
  const [jobs, setJobs] = useState<Job[]>([])
  const [open, setOpen] = useState(false)
  const [focusedAutomatic, setFocusedAutomatic] = useState<string>()
  const [updatingAutomatic, setUpdatingAutomatic] = useState<string>()
  const [automaticError, setAutomaticError] = useState('')
  const activeId = useRef<string | undefined>(undefined)
  const automatic = tasks.filter(task => task.options.afterDownloadTranscription)
  const runningAutomatic = automatic.find(task => task.automaticTranscription?.kind === 'running')
  const automaticList = focusedAutomatic ? automatic.filter(task => task.id === focusedAutomatic) :
    [...automatic].reverse().sort((left, right) => Number(right === runningAutomatic) - Number(left === runningAutomatic)).slice(0, 12)

  function update(id: string, change: Partial<Job>) {
    setJobs(items => items.map(job => job.id === id ? { ...job, ...change } : job))
  }

  function start(sources: BatchMediaSource[], output: BatchTranscriptionOutput) {
    launch(sources, { kind: 'transcription', output })
  }

  function translate(sources: HistorySubtitle[], skipExisting: boolean) {
    launch(sources, { kind: 'translation', skipExisting })
  }

  function launch(sources: BatchMediaSource[], work: Work) {
    if (activeId.current || runningAutomatic) throw new Error('已有字幕或转写任务正在处理。')
    const id = historyJobId()
    activeId.current = id
    const name = sources.length === 1 ? sources[0].name : `${sources.length} 个文件`
    const job: Job = { id, name, sources, work, total: sources.length, state: 'starting' }
    setJobs(items => [job, ...items].slice(0, 12))
    function updateProgress(progress: BatchTranscriptionProgress) {
      setJobs(items => items.map(job => job.id !== id ? job : {
        ...job, progress, state: job.state === 'stopping' ? 'stopping' : 'running',
      }))
    }
    const operation = work.kind === 'transcription' ? api.transcribeHistoryBatch(sources, work.output, id, updateProgress) :
      api.translateHistorySubtitles(sources.filter((source): source is HistorySubtitle => 'taskId' in source),
        work.skipExisting, id, updateProgress)
    void operation.then(receipt => {
      if (receipt) update(id, { state: 'finished', receipt })
      else setJobs(items => items.filter(job => job.id !== id))
    }, failure => {
      update(id, { state: 'failed', error: message(failure) })
    }).finally(() => {
      if (activeId.current === id) activeId.current = undefined
    })
  }

  async function stop(job: Job) {
    if (job.state !== 'running') return
    update(job.id, { state: 'stopping', error: undefined })
    try {
      await api.cancelHistoryOperation(job.id)
    } catch (failure) {
      setJobs(items => items.map(item => item.id === job.id && item.state === 'stopping' ?
        { ...item, state: 'running', error: message(failure) } : item))
    }
  }

  async function reveal(job: Job, index: number) {
    try {
      await api.revealHistoryVideo(job.id, index)
    } catch (failure) {
      update(job.id, { error: message(failure) })
    }
  }

  function retry(job: Job, sources: BatchMediaSource[]) {
    try {
      launch(sources, job.work)
      update(job.id, { retryStarted: true, error: undefined })
    } catch (failure) {
      update(job.id, { error: message(failure) })
    }
  }

  async function updateAutomatic(id: string, action: 'stop' | 'resume') {
    setAutomaticError('')
    setUpdatingAutomatic(id)
    try {
      await (action === 'stop' ? api.cancelAutomaticTranscription(id) : api.resumeAutomaticTranscription(id))
    } catch (failure) {
      setAutomaticError(message(failure))
    } finally {
      setUpdatingAutomatic(undefined)
    }
  }

  const active = Boolean(runningAutomatic) || jobs.some(isActiveTranscriptionJob)
  const historyIds = open ? new Set(tasks.filter(task => task.status === 'done').map(task => task.id)) : undefined
  function openVersions(id: string) {
    setOpen(false)
    onOpenVersions(id)
  }
  function showAutomatic(id: string) {
    setFocusedAutomatic(id)
    setAutomaticError('')
    setOpen(true)
  }
  function show() {
    setFocusedAutomatic(undefined)
    setAutomaticError('')
    setOpen(true)
  }
  return <BackgroundContext.Provider value={{ active, start, translate, show, showAutomatic, jobs, automatic }}>
    {children}
    {open && <Modal title="转写与翻译任务" className="batch-media-dialog" onClose={() => setOpen(false)}>
      <div className="batch-media-body transcription-jobs">
        {jobs.length === 0 && automaticList.length === 0 && <p className="field-hint">提交转写或翻译后，可以在这里查看进度和文件。</p>}
        {focusedAutomatic && <button type="button" className="media-link-button" onClick={show}>查看所有转写任务</button>}
        {automaticList.map(task => {
          const state = task.automaticTranscription
          const progress = task.automaticTranscriptionProgress
          const running = state?.kind === 'running'
          return <article className="transcription-job" key={task.id}>
            <h3>{task.item.title}</h3>
            {!state && <p role="status">{task.status === 'done' ? '已下载，等待转写' : '等待下载完成'}</p>}
            {running && (progress ? <CurrentProgress progress={progress} /> : <p role="status">正在准备转写…</p>)}
            {state?.kind === 'finished' && <div className="transcription-job-result">
              <p role="status">转写完成</p>
              {!!task.transcriptionFiles?.length && <button type="button" className="secondary-button"
                aria-label={'查看转写版本 ' + task.item.title} onClick={() => openVersions(task.id)}>查看转写版本</button>}
            </div>}
            {state?.kind === 'cancelled' && <p role="status">已停止自动转写</p>}
            {state?.kind === 'interrupted' && <p role="status">转写已中断</p>}
            {state?.kind === 'failed' && <p className="dialog-error" role="alert">{state.error}</p>}
            {(!state || running) && <button type="button" className="media-link-button" disabled={Boolean(updatingAutomatic)}
              onClick={() => void updateAutomatic(task.id, 'stop')}>{running ? '停止转写' : '取消自动转写'}</button>}
            {(state?.kind === 'failed' || state?.kind === 'interrupted' || state?.kind === 'cancelled') &&
              <button type="button" className="secondary-button" disabled={Boolean(updatingAutomatic)}
                onClick={() => void updateAutomatic(task.id, 'resume')}>{task.status === 'done' ? '继续转写' : '恢复下载后转写'}</button>}
          </article>
        })}
        {automaticError && <p className="dialog-error" role="alert">{automaticError}</p>}
        {!focusedAutomatic && jobs.map(job => {
          const translating = job.work.kind === 'translation'
          const outputs = job.receipt?.results.flatMap(item => {
            const taskId = !translating && !job.receipt?.directory && 'taskId' in item && historyIds?.has(item.taskId)
              ? item.taskId : undefined
            return [
              { name: item.output, index: item.outputIndex, taskId },
              { name: item.transcript, index: item.transcriptIndex, taskId: undefined },
            ]
          }).filter(file => file.name != null) ?? []
          const versionTasks = [...new Set(outputs.flatMap(file => file.taskId ? [file.taskId] : []))]
          const failures = job.receipt?.results.filter(item => item.error) ?? []
          const saved = new Set(job.receipt?.results.filter(item => item.output).map(sourceKey))
          const remaining = job.receipt ? job.sources.filter(source => !saved.has(sourceKey(source))) : []
          const progress = job.progress
          const verb = translating ? '翻译' : '转写'
          return <article className="transcription-job" key={job.id}>
            <h3>{job.name}</h3>
            {job.state === 'starting' && <p role="status">正在准备{verb}…</p>}
            {progress && (job.state === 'running' || job.state === 'stopping') &&
              <CurrentProgress progress={progress} stopping={job.state === 'stopping'} />}
            {job.state === 'running' && <button type="button" className="media-link-button" onClick={() => void stop(job)}>停止{verb}</button>}
            {job.receipt && <>
              <div className="transcription-job-result">
                <p role="status">{job.receipt.cancelled ? '已停止' : '已结束'} · {translating ? '已保存' : '已生成'} {outputs.length} 个文件{failures.length > 0 && ` · ${failures.length} 项失败`}</p>
                {versionTasks.length === 1 && <button type="button" className="secondary-button"
                  onClick={() => openVersions(versionTasks[0])}>查看转写版本</button>}
              </div>
              {outputs.length > 0 && <details>
                <summary>查看生成的文件</summary>
                <ul>{outputs.map((file, index) => <li key={index}>
                  <span>{file.name}</span>
                  {file.index != null && <button type="button" className="media-link-button" aria-label={'定位 ' + file.name}
                    onClick={() => void reveal(job, file.index!)}>定位</button>}
                  {versionTasks.length > 1 && file.taskId && <button type="button" className="media-link-button"
                    aria-label={'查看转写版本 ' + file.name} onClick={() => openVersions(file.taskId!)}>查看转写版本</button>}
                </li>)}</ul>
              </details>}
              {failures.length > 0 && <ul>{failures.map((item, index) => <li key={index}>{item.name} · {item.error}</li>)}</ul>}
            </>}
            {job.error && <p className="dialog-error" role="alert">{job.error}</p>}
            {!job.retryStarted && (remaining.length > 0 || (translating && job.state === 'failed')) &&
              <button type="button" className="secondary-button" disabled={active}
                onClick={() => retry(job, job.state === 'failed' ? job.sources : remaining)}>{translating ?
                  (job.sources.length === 1 ? '重新翻译' : '继续未完成字幕') :
                  job.receipt?.cancelled ? '继续剩余文件' : '重试未完成文件'}</button>}
          </article>
        })}
      </div>
    </Modal>}
  </BackgroundContext.Provider>
}

export function TranscriptionStatus() {
  const { active, automatic, jobs, show } = useBackgroundTranscription()
  const running = automatic.find(task => task.automaticTranscription?.kind === 'running')
  const pending = automatic.filter(task => !task.automaticTranscription && task.status === 'done').length
  const latest = jobs[0]
  const progress = running?.automaticTranscriptionProgress ?? latest?.progress
  const verb = !running && latest?.work.kind === 'translation' ? '翻译' : '转写'
  const label = active ? (progress && (running || latest?.state === 'running') ?
    `${verb} · ${progress.finished}/${progress.total}${progress.percent == null ? '' : ` · ${progress.percent}%`}` :
    latest?.state === 'stopping' ? '正在停止' + verb : '正在准备' + verb) :
    pending ? `等待转写 · ${pending} 项` :
    latest?.state === 'failed' || (latest?.receipt && !latest.receipt.cancelled && latest.receipt.results.some(result => result.error)) ?
      verb + '结果待查看' : latest?.receipt && !latest.receipt.cancelled ? verb + '已完成' : '转写与翻译任务'
  return <button className="media-link-button transcription-status" type="button" aria-haspopup="dialog" onClick={show}>
    <Icon name="subs" tiny />{label}
  </button>
}
