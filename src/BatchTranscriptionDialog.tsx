import { useEffect, useId, useRef, useState } from 'react'
import { api, message } from './api'
import type { BatchMediaDiscovery, BatchMediaSource, OutputTrack, Task, TranscriptionFormat } from './api'
import { useBackgroundTranscription } from './BackgroundTranscription'
import { DeepSeekConnectionCheck } from './DeepSeekConnectionCheck'
import { softMp4Hint, transcriptionTranslationOptions, type TranscriptionLanguage, type TranscriptionOutputLanguage, type TranscriptionSettingsValue } from './transcription'
import { TranscriptionSettings } from './TranscriptionSettings'
import { TranscriptionOutputOptions } from './TranscriptionOutputOptions'
import { useDeepSeekReadiness, useTranscriptionReadiness } from './useTranscriptionReadiness'
import { Icon, Modal } from './ui'
import './batch-media.css'

const taskLimit = 100
const fileKey = (source: BatchMediaSource) =>
  'localId' in source ? source.localId : JSON.stringify([source.taskId, source.name])
const defaultFiles = (plan?: BatchMediaDiscovery) => new Set(plan?.files.slice(0, plan.limit).map(fileKey))
const sourceModes = [{ id: 'history', label: '历史成品' }, { id: 'local', label: '本地文件' }] as const
const outputKinds = [
  { id: 'subtitles', label: '字幕文件', detail: '单独保存 SRT，可导入播放器或剪辑软件', icon: 'subs' },
  { id: 'soft', label: '软字幕视频', detail: '播放时可开关字幕', icon: 'video' },
  { id: 'hard', label: '硬字幕视频', detail: '另存 MP4，字幕固定在画面上', icon: 'video' },
  { id: 'text', label: '纯文字稿', detail: '保存 TXT，方便阅读和复制', icon: 'clipboard' },
] as const

type OutputKind = typeof outputKinds[number]['id']
type AudioCheck = { source: BatchMediaSource; tracks: OutputTrack[] | null }

function toggleSelected(keys: ReadonlySet<string>, key: string, checked: boolean) {
  const next = new Set(keys)
  if (checked) next.add(key)
  else next.delete(key)
  return next
}

export default function BatchTranscriptionDialog({ tasks, settings, onConfigured, onClose, initialSource, initialPlan, historyTask, reviewedFile, onBusyChange, title = '生成字幕' }: {
  tasks: Task[]
  settings?: TranscriptionSettingsValue
  onConfigured: (settings: TranscriptionSettingsValue) => void
  onClose: () => void
  initialSource?: 'history' | 'local'
  initialPlan?: BatchMediaDiscovery
  historyTask?: Task
  reviewedFile?: { source: BatchMediaSource; audio: OutputTrack[]; hasVideo: boolean }
  onBusyChange?: (busy: boolean) => void
  title?: string
}) {
  const [sourceMode, setSourceMode] = useState<'history' | 'local'>(initialSource ?? (tasks.length ? 'history' : 'local'))
  const [tasksChecked, setTasksChecked] = useState<ReadonlySet<string>>(new Set())
  const [plan, setPlan] = useState<BatchMediaDiscovery | undefined>(() => reviewedFile ?
    { files: [reviewedFile.source], warnings: [], limit: 1 } : initialPlan)
  const [filesChecked, setFilesChecked] = useState<ReadonlySet<string>>(() => defaultFiles(plan))
  const [planning, setPlanning] = useState(Boolean(historyTask))
  const [historyLookup, setHistoryLookup] = useState(0)
  const [settingUp, setSettingUp] = useState(false)
  const [language, setLanguage] = useState<TranscriptionLanguage>()
  const [format, setFormat] = useState<TranscriptionFormat>('srt')
  const [outputKind, setOutputKind] = useState<OutputKind>('subtitles')
  const [softContainer, setSoftContainer] = useState<'softMp4' | 'soft'>('softMp4')
  const [audioChoice, setAudioChoice] = useState<{ source: BatchMediaSource; index: number }>()
  const [audioCheck, setAudioCheck] = useState<AudioCheck>()
  const [audioRetry, setAudioRetry] = useState(0)
  const [includeTranscript, setIncludeTranscript] = useState(false)
  const [outputLanguage, setOutputLanguage] = useState<TranscriptionOutputLanguage>()
  const [editingKey, setEditingKey] = useState(false)
  const [savingKey, setSavingKey] = useState(false)
  const [keyInput, setKeyInput] = useState('')
  const [keyError, setKeyError] = useState('')
  const background = useBackgroundTranscription()
  const [error, setError] = useState('')
  const formatGroup = useId()
  const startButton = useRef<HTMLButtonElement>(null)
  const focusAfterSetup = useRef(false)
  const busy = planning || settingUp || savingKey
  const hasFiles = Boolean(plan?.files.length)
  const { state: setupState, recheck } = useTranscriptionReadiness(settings, hasFiles)
  const canTranscribe = setupState === 'ready'
  const { configured: deepSeekReady, error: keyReadError } = useDeepSeekReadiness(canTranscribe)
  const selectedOutputLanguage = outputLanguage ?? (deepSeekReady ? 'zh' : 'original')
  const needsKey = selectedOutputLanguage !== 'original' && !deepSeekReady
  const outputFormat = outputKind === 'text' ? 'txt' : outputKind === 'subtitles' ? format : 'srt'
  const video = outputKind === 'soft' ? softContainer : outputKind === 'hard' ? 'hard' : undefined
  const selectedLanguage = language ?? settings?.language ?? 'auto'
  const selectedTasks = tasks.filter(task => tasksChecked.has(task.id))
  const selectedFiles = plan?.files.filter(file => filesChecked.has(fileKey(file))) ?? []
  const singleFile = selectedFiles.length === 1 ? selectedFiles[0] : undefined
  const fileToCheck = reviewedFile ? undefined : singleFile
  const checkedAudio = audioCheck?.source === singleFile ? audioCheck : undefined
  const audioTracks = reviewedFile?.audio ?? checkedAudio?.tracks
  const audioError = checkedAudio?.tracks === null
  const defaultAudio = audioTracks?.find(track => track.default) ?? audioTracks?.[0]
  const audioStream = audioChoice && audioChoice.source === singleFile && audioTracks?.some(track => track.index === audioChoice.index)
    ? audioChoice.index : undefined
  const noAudio = audioTracks?.length === 0
  const historyTaskId = historyTask?.id

  useEffect(() => {
    onBusyChange?.(busy)
    return () => { onBusyChange?.(false) }
  }, [busy, onBusyChange])

  useEffect(() => {
    if (!historyTaskId) return
    let current = true
    void api.prepareHistoryMedia([historyTaskId]).then(result => {
      if (current) {
        setPlan(result)
        setFilesChecked(defaultFiles(result))
      }
    }, failure => {
      if (current) setError(message(failure))
    }).finally(() => { if (current) setPlanning(false) })
    return () => { current = false }
  }, [historyTaskId, historyLookup])

  useEffect(() => {
    if (!fileToCheck || !canTranscribe) return
    let current = true
    setAudioCheck(undefined)
    void api.transcriptionAudioTracks(fileToCheck).then(tracks => {
      if (current) setAudioCheck({ source: fileToCheck, tracks })
    }, () => {
      if (current) setAudioCheck({ source: fileToCheck, tracks: null })
    })
    return () => { current = false }
  }, [fileToCheck, canTranscribe, audioRetry])

  useEffect(() => {
    if (focusAfterSetup.current && canTranscribe && !settingUp && deepSeekReady !== undefined) {
      focusAfterSetup.current = false
      startButton.current?.focus()
    }
  }, [canTranscribe, settingUp, deepSeekReady])

  function retryHistoryLookup() {
    setPlanning(true)
    setPlan(undefined)
    setError('')
    setHistoryLookup(previous => previous + 1)
  }

  async function prepare() {
    setPlanning(true)
    setError('')
    try {
      const result = sourceMode === 'local' ? await api.pickTranscriptionMedia() :
        await api.prepareHistoryMedia(selectedTasks.map(task => task.id))
      if (!result) return
      setPlan(result)
      setFilesChecked(defaultFiles(result))
    } catch (failure) {
      setError(message(failure))
    } finally {
      setPlanning(false)
    }
  }

  function start() {
    if (busy || background.active || !canTranscribe || deepSeekReady === undefined || needsKey || noAudio || !selectedFiles.length) return
    setError('')
    try {
      const sources = selectedFiles.map(source => 'localId' in source ?
        { localId: source.localId, name: source.name } : { taskId: source.taskId, name: source.name })
      background.start(sources, {
        format: outputFormat, language: selectedLanguage, includeTranscript: outputFormat !== 'txt' && includeTranscript,
        video, ...transcriptionTranslationOptions(selectedOutputLanguage), audioStream,
      })
      onClose()
    } catch (failure) {
      setError(message(failure))
    }
  }

  async function saveKey(nextKey: string | null) {
    if (busy) return
    setSavingKey(true)
    setKeyError('')
    try {
      const ready = await api.saveDeepSeekTranslationKey(nextKey)
      setOutputLanguage(!ready ? 'original' : selectedOutputLanguage === 'bilingual' ? 'bilingual' : 'zh')
      setKeyInput('')
      setEditingKey(false)
    } catch (failure) {
      setKeyError(message(failure))
    } finally {
      setSavingKey(false)
    }
  }

  return <Modal title={title} className="batch-media-dialog" onClose={onClose} closeDisabled={busy}>
    <div className="batch-media-body">
      {reviewedFile ? <p className="detail-name">{reviewedFile.source.name}</p> : historyTask ?
        <p className="detail-name">{historyTask.item.title}</p> : <div className="batch-media-modes" role="group" aria-label="媒体来源">
        {sourceModes.map(mode => <button type="button" className="secondary-button" key={mode.id}
          aria-pressed={mode.id === sourceMode} disabled={busy} onClick={() => {
            if (mode.id === sourceMode) return
            setSourceMode(mode.id)
            setPlan(undefined)
            setError('')
          }}>{mode.label}</button>)}
      </div>}
      {plan ? <>
        {historyTask && !hasFiles && <p role="status" className="field-hint">找不到可转写的成品。文件移动过的话，可以在成品详情中重新关联。</p>}
        {!reviewedFile && (hasFiles || !historyTask) && <div className="batch-media-selection">
          <span role="status">已选 {selectedFiles.length} / {plan.files.length} 个媒体文件</span>
          <button type="button" className="secondary-button" disabled={busy || !plan.files.length}
            onClick={() => setFilesChecked(defaultFiles(plan))}>
            {plan.files.length > plan.limit ? `勾选前 ${plan.limit} 个` : '勾选全部文件'}
          </button>
          <button type="button" className="media-link-button" disabled={busy || !selectedFiles.length}
            onClick={() => setFilesChecked(new Set())}>取消勾选</button>
        </div>}
        <ul className="batch-media-list" aria-label="要转写的媒体文件">
          {!reviewedFile && plan.files.map(file => {
            const key = fileKey(file)
            const checked = filesChecked.has(key)
            return <li key={key}><label>
              <input type="checkbox" checked={checked} disabled={busy || (!checked && selectedFiles.length >= plan.limit)}
                onChange={event => setFilesChecked(toggleSelected(filesChecked, key, event.target.checked))} />
              <span><strong>{file.name}</strong>{file.title && !historyTask && <small>{file.title}</small>}</span>
            </label></li>
          })}
        </ul>
        {plan.warnings.length > 0 && <details className="batch-media-warnings" open={plan.files.length === 0}>
          <summary>{plan.warnings.length} 项需要检查</summary>
          <ul>{plan.warnings.map((warning, index) => <li key={index}>{warning}</li>)}</ul>
        </details>}
        {hasFiles && !settingUp && setupState === 'checking' && <p className="field-hint" role="status">正在检查转写配置…</p>}
        {hasFiles && !settingUp && setupState === 'unavailable' && <div className="field-hint">
          <p role="alert">暂时无法检查转写配置。</p>
          <button className="secondary-button" type="button" onClick={recheck}>重新检查</button>
        </div>}
        {hasFiles && canTranscribe && !settingUp && <>
          <fieldset className="batch-transcription-formats" disabled={busy}>
            <legend>生成内容</legend>
            {outputKinds.filter(option => reviewedFile?.hasVideo !== false || option.id === 'subtitles' || option.id === 'text').map(option => <label key={option.id}>
              <input type="radio" name={formatGroup} checked={outputKind === option.id} onChange={() => setOutputKind(option.id)} />
              <Icon name={option.icon} />
              <span><strong>{option.label}</strong><small>{option.detail}</small></span>
            </label>)}
          </fieldset>
          {outputKind === 'soft' && <>
            <div className="batch-transcription-language">
              <label>软字幕视频格式
                <select value={softContainer} disabled={busy}
                  onChange={event => setSoftContainer(event.currentTarget.value === 'soft' ? 'soft' : 'softMp4')}>
                  <option value="softMp4">MP4 · 兼容播放</option>
                  <option value="soft">MKV · 保留原轨道</option>
                </select>
              </label>
            </div>
            {softContainer === 'softMp4' && <p className="field-hint">{softMp4Hint}</p>}
          </>}
          {video && <p className="field-hint">{video === 'hard' ? '硬字幕需要重新编码。' : ''}原视频会保留。
            {audioStream !== undefined && '生成的视频默认播放所选音轨。'}{!reviewedFile && '纯音频会单独保存字幕文件。'}</p>}
          {singleFile && audioTracks && audioTracks.length > 1 && <div className="batch-transcription-language">
            <label>转写音轨
              <select value={audioStream ?? defaultAudio?.index} disabled={busy} onChange={event => {
                const index = Number(event.currentTarget.value)
                setAudioChoice(index === defaultAudio?.index ? undefined : { source: singleFile, index })
              }}>
                {audioTracks.map((track, index) => <option key={track.index} value={track.index}>
                  {[`音轨 ${index + 1}`, track.language || '未标注语言', track.title, track === defaultAudio ? '默认' : null].filter(Boolean).join(' · ')}
                </option>)}
              </select>
            </label>
          </div>}
          {noAudio && <p className="field-hint" role="status">所选文件没有可转写的音轨。</p>}
          {audioError && <p className="field-hint">
            无法读取音轨。开始转写时会尝试使用默认音轨。 <button className="media-link-button" type="button"
              disabled={busy} onClick={() => setAudioRetry(previous => previous + 1)}>重新检查音轨</button>
          </p>}
          <div className="batch-transcription-language">
            <label>成品语言
              <select value={selectedOutputLanguage} disabled={busy || deepSeekReady === undefined}
                onChange={event => setOutputLanguage(event.currentTarget.value as TranscriptionOutputLanguage)}>
                <option value="zh">简体中文（DeepSeek 翻译）</option>
                <option value="bilingual">双语 · 中文和原文（DeepSeek）</option>
                <option value="original">保留原声语言</option>
              </select>
            </label>
            {deepSeekReady !== undefined && !needsKey && <button type="button" className="media-link-button" disabled={busy}
              aria-expanded={editingKey} onClick={() => {
                setEditingKey(!editingKey)
                setKeyInput('')
              }}>{editingKey ? '收起配置' : deepSeekReady ? '管理 DeepSeek' : '配置 DeepSeek'}</button>}
          </div>
          {deepSeekReady === undefined && <p className="field-hint" role="status">正在检查翻译配置…</p>}
          {deepSeekReady === false && !editingKey && !needsKey && <p className="field-hint">配置一次 DeepSeek，之后默认生成简体中文。</p>}
          {selectedOutputLanguage !== 'original' && deepSeekReady && !editingKey &&
            <p className="field-hint">{selectedOutputLanguage === 'bilingual' ? '每段先显示中文，再显示原文，沿用原时间轴。' :
              '本机识别语音，DeepSeek 翻译文字并保留字幕时间轴。'}</p>}
          {deepSeekReady && !editingKey && selectedOutputLanguage !== 'original' &&
            <DeepSeekConnectionCheck disabled={busy} />}
          {(editingKey || needsKey) && <form className="batch-transcription-key" onSubmit={event => {
            event.preventDefault()
            if (keyInput.trim()) void saveKey(keyInput)
          }}>
            <p className="field-hint">密钥保存在这台电脑的 QuickDownload 数据目录，重开应用后可继续使用。</p>
            <label>DeepSeek API 密钥
              <input type="password" value={keyInput} maxLength={256} autoComplete="off"
                onChange={event => setKeyInput(event.currentTarget.value)} disabled={busy} placeholder="输入 API 密钥" />
            </label>
            <div>
              <button type="button" className="media-link-button" disabled={busy}
                onClick={() => void api.openSourcePage('https://platform.deepseek.com/api_keys').catch(failure => setKeyError(message(failure)))}>
                获取 API 密钥
              </button>
              {deepSeekReady && <button type="button" className="media-link-button" disabled={busy}
                onClick={() => void saveKey(null)}>移除密钥</button>}
              <button type="submit" className="secondary-button" disabled={busy || !keyInput.trim()}>
                {savingKey ? '正在保存…' : deepSeekReady ? '更新密钥' : selectedOutputLanguage === 'bilingual' ? '保存并启用双语' : '保存并启用中文'}
              </button>
            </div>
            {deepSeekReady && <DeepSeekConnectionCheck disabled={busy} />}
          </form>}
          {(keyError || keyReadError) && <p className="field-hint" role="alert">{keyError || keyReadError}</p>}
          <details className="batch-transcription-options">
            <summary>更多转写选项{outputKind === 'subtitles' && format !== 'srt' && ` · ${format.toUpperCase()}`}</summary>
            <div className="batch-media-options">
              <TranscriptionOutputOptions language={selectedLanguage} format={outputFormat} includeTranscript={includeTranscript}
                disabled={busy} onLanguage={setLanguage} onFormat={outputKind === 'subtitles' ? setFormat : undefined}
                onIncludeTranscript={setIncludeTranscript} />
            </div>
            {selectedFiles.length > 1 && <p className="field-hint">每个文件使用默认音轨。未标记默认音轨时使用第一条音轨。</p>}
          </details>
          <p className="batch-transcription-destination"><Icon name="folder" tiny />成品保存到原文件所在的文件夹。</p>
        </>}
        {hasFiles && (setupState === 'needed' || settingUp) && <>
          <TranscriptionSettings value={settings} onChange={value => {
            focusAfterSetup.current = true
            setError('')
            onConfigured(value)
            recheck()
          }} onBusyChange={setSettingUp} inline />
        </>}
      </> : historyTask ? planning && <p role="status" className="field-hint">正在查找下载成品…</p> :
        sourceMode === 'local' ? <p className="field-hint">选择电脑里的录音或视频，批量生成字幕或文字稿。</p> : <>
        {!tasks.length && <p className="field-hint">当前没有可转写的历史成品。可切换到「本地文件」。</p>}
        <div className="batch-media-selection">
          <span role="status">已选 {selectedTasks.length} / {tasks.length} 个历史任务</span>
          <button type="button" className="secondary-button" disabled={busy || !tasks.length} onClick={() => {
            setTasksChecked(new Set(tasks.slice(0, taskLimit).map(task => task.id)))
          }}>{tasks.length > taskLimit ? `勾选前 ${taskLimit} 项` : '全选当前结果'}</button>
          <button type="button" className="media-link-button" disabled={busy || !selectedTasks.length}
            onClick={() => setTasksChecked(new Set())}>取消勾选</button>
        </div>
        <ul className="batch-media-list" aria-label="历史媒体任务">
          {tasks.map(task => {
            const checked = tasksChecked.has(task.id)
            return <li key={task.id}><label>
              <input type="checkbox" checked={checked} disabled={busy || (!checked && selectedTasks.length >= taskLimit)}
                onChange={event => setTasksChecked(toggleSelected(tasksChecked, task.id, event.target.checked))} />
              <span><strong>{task.item.title}</strong><small>{task.item.source}</small></span>
            </label></li>
          })}
        </ul>
      </>}
      {background.active && <p className="field-hint">
        已有转写任务正在处理。 <button type="button" className="media-link-button" onClick={background.show}>查看转写任务</button>
      </p>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
    </div>
    <div className="dialog-actions">
      <button type="button" className="secondary-button" disabled={busy} onClick={() => {
          if (reviewedFile || historyTask || !plan) onClose()
          else if (sourceMode === 'local') void prepare()
          else {
            setPlan(undefined)
            setError('')
          }
        }}>{reviewedFile ? '返回成品详情' : historyTask ? '返回任务列表' : plan ? sourceMode === 'local' ? '重新选择文件' : '返回选择任务' : '取消'}</button>
      {plan && canTranscribe && !settingUp &&
        <button type="button" className="primary-button" ref={startButton} disabled={busy || background.active || needsKey || noAudio || deepSeekReady === undefined || !selectedFiles.length}
          onClick={start}><Icon name="subs" tiny />后台转写</button>}
      {historyTask && !planning && !hasFiles && <button type="button" className="primary-button" onClick={retryHistoryLookup}>重新查找成品</button>}
      {!historyTask && !plan && <button type="button" className="primary-button" disabled={busy || (sourceMode === 'history' && !selectedTasks.length)}
          onClick={() => void prepare()}>{sourceMode === 'local' ? '选择音视频文件' : planning ? '正在核对…' : '核对成品'}</button>}
    </div>
  </Modal>
}
