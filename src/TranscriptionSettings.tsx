import { useEffect, useId, useRef, useState } from 'react'
import type { ReactNode } from 'react'
import { open } from '@tauri-apps/plugin-dialog'
import { api, message } from './api'
import {
  defaultTranscriptionSettings, transcriptionConfigured,
} from './transcription'
import type { TranscriptionLanguage, TranscriptionQuality, TranscriptionSettingsValue, TranscriptionSetup } from './transcription'
import { Icon } from './ui'
import './transcription-settings.css'

type Props = {
  value?: TranscriptionSettingsValue
  onChange: (value: TranscriptionSettingsValue) => void
  onBusyChange?: (working: boolean) => void
  disabled?: boolean
  inline?: boolean
  mediaActions?: (working: boolean, configured: boolean) => ReactNode
}

const fields = [
  { key: 'model', label: '模型文件', placeholder: '选择电脑里的 .bin 模型' },
  { key: 'executable', label: '转写程序', placeholder: '选择已安装的 whisper-cli' },
] as const

const qualities = {
  balanced: { label: '均衡', detail: '适合大多数会议、课程和采访' },
  fast: { label: '快速', detail: '更快出稿，适合人声清楚的录音' },
  accurate: { label: '高质量', detail: '优先识别准确度，转写耗时更长' },
} satisfies Record<TranscriptionQuality, { label: string; detail: string }>
const qualityOrder: TranscriptionQuality[] = ['balanced', 'fast', 'accurate']

const downloadSize = (bytes: number) => `${Math.round(bytes / 1_000_000)} MB`
const fileName = (path: string | null) => path?.split(/[\\/]/).pop()

export function TranscriptionSettings({ value = defaultTranscriptionSettings, onChange, onBusyChange, disabled, inline, mediaActions }: Props) {
  const [picking, setPicking] = useState(false)
  const [error, setError] = useState('')
  const [setup, setSetup] = useState<TranscriptionSetup | null>(null)
  const [setupFailed, setSetupFailed] = useState(false)
  const [installing, setInstalling] = useState<TranscriptionQuality | null>(null)
  const [cancelling, setCancelling] = useState(false)
  const [applying, setApplying] = useState(false)
  const [openingDownload, setOpeningDownload] = useState(false)
  const [draft, setDraft] = useState<TranscriptionSettingsValue>()
  const [feedback, setFeedback] = useState('')
  const [choosingQuality, setChoosingQuality] = useState(false)
  const introId = useId()
  const qualityId = useId()
  const qualityHeading = useRef<HTMLHeadingElement>(null)
  const configurationError = setup?.configurationError
  const configured = Boolean(setup && transcriptionConfigured(value) && !configurationError)
  const custom = draft ?? value
  const bundled = setup?.bundledExecutable
  const canApply = Boolean(custom.model && (custom.executable || bundled))
  const progress = setup?.progress
  const downloading = installing !== null || Boolean(progress)
  const working = downloading || applying || picking || openingDownload
  const active = configured ? setup?.active : null
  const downloadFailure = downloading ? null : setup?.downloadFailure
  const failedDownload = setup?.choices.find(choice => choice.quality === downloadFailure?.quality && !choice.installed)
  const displayedError = error || downloadFailure?.message
  const showPreferences = !inline || Boolean(mediaActions)
  const percent = progress?.total ? Math.floor(progress.downloaded / progress.total * 100) : 0
  const hasModelFiles = setup?.choices.some(choice => choice.installed || choice.partialBytes)
  // Embedded panels open after the user has already asked to transcribe.
  const showEnableButton = bundled && !configured && showPreferences && !choosingQuality &&
    !downloading && !configurationError && !downloadFailure && !hasModelFiles

  useEffect(() => {
    let live = true
    let timer: number | undefined
    async function update() {
      let interval = installing ? 350 : 2400
      try {
        const status = await api.transcriptionSetup()
        if (live) {
          setSetup(status)
          setSetupFailed(false)
        }
        if (status.progress) interval = 350
      } catch {
        if (live) setSetupFailed(true)
      }
      if (live) timer = window.setTimeout(() => void update(), interval)
    }
    void update()
    return () => { live = false; window.clearTimeout(timer) }
  }, [installing, applying, value.executable, value.model])

  useEffect(() => { onBusyChange?.(working) }, [onBusyChange, working])

  useEffect(() => {
    if (choosingQuality) qualityHeading.current?.focus()
  }, [choosingQuality])

  async function install(quality: TranscriptionQuality) {
    if (working) return
    setInstalling(quality)
    setError('')
    setFeedback('')
    let commandError = ''
    try {
      const settings = await api.installTranscriptionModel(quality, value.language)
      if (settings) {
        setDraft(undefined)
        onChange(settings)
        setFeedback(`已启用${qualities[quality].label}转写，可离线使用。`)
      } else {
        setFeedback('已暂停下载。再次选择这档质量可继续。')
      }
    } catch (failure) {
      commandError = message(failure)
    } finally {
      const status = await api.transcriptionSetup().catch(() => null)
      if (status) setSetup(status)
      if (commandError && !status?.downloadFailure) setError(commandError)
      setInstalling(null)
    }
  }

  async function cancel() {
    setCancelling(true)
    try {
      await api.cancelTranscriptionModel()
    } catch (failure) {
      setError(message(failure))
    } finally {
      setCancelling(false)
    }
  }

  async function openModelDownload(url: string) {
    setOpeningDownload(true)
    try {
      await api.openSourcePage(url)
      setFeedback('模型下载完成后，点击「使用本地模型」选择下载的文件。')
    } catch (failure) {
      setError(message(failure))
    } finally {
      setOpeningDownload(false)
    }
  }

  async function choose(field: typeof fields[number], useBundledProgram = false) {
    if (working) return
    setError('')
    setFeedback('')
    setPicking(true)
    try {
      const file = await open({
        title: useBundledProgram ? '选择本地转写模型' : '选择' + field.label,
        defaultPath: custom[field.key] ?? undefined,
        directory: false,
        multiple: false,
        filters: field.key === 'model' ? [{ name: 'Whisper 模型', extensions: ['bin'] }] : undefined,
      })
      if (file && useBundledProgram) {
        await apply({ ...value, model: file, executable: null }, '已启用本地模型，可离线使用。')
      } else if (file) setDraft({ ...custom, [field.key]: file })
    } catch (failure) {
      setError(message(failure))
    } finally {
      setPicking(false)
    }
  }

  async function apply(next: TranscriptionSettingsValue, notice: string) {
    if (working) return
    setApplying(true)
    setError('')
    setFeedback('')
    try {
      const settings = await api.applyTranscriptionSettings(next)
      setSetup(await api.transcriptionSetup().catch(() => null))
      setDraft(undefined)
      onChange(settings)
      setFeedback(notice)
    } catch (failure) {
      setError(message(failure))
    } finally {
      setApplying(false)
    }
  }

  const choices = bundled && <div className="transcription-qualities" id={qualityId} hidden={Boolean(showEnableButton)}>
    {!configured && <h4 ref={qualityHeading} tabIndex={-1}>选择转写质量</h4>}
    <div className="transcription-choices" role="group" aria-label="转写质量" aria-describedby={introId}>
      {qualityOrder.map(quality => {
        const choice = setup.choices.find(choice => choice.quality === quality)
        if (!choice) return null
        const { label, detail } = qualities[quality]
        const recommended = quality === 'balanced' && !configured
        const enabled = active === quality && choice.installed
        const pending = (progress?.quality ?? installing) === quality
        const partial = choice.partialBytes ?? 0
        const failed = downloadFailure?.quality === quality
        const action = pending ? '正在准备' : enabled ? '使用中' : failed && choice.installed ? '重试启用' :
          choice.installed ? '启用已下载模型' : partial ? '继续下载' : failed ? '重试下载' : '下载并启用'
        const size = choice.installed || pending ? null : partial ?
          `${downloadSize(partial)} / ${downloadSize(choice.bytes)}` : downloadSize(choice.bytes)
        return <button type="button" className="transcription-choice" key={quality} data-active={enabled}
          data-recommended={recommended} aria-label={[label, recommended ? '推荐' : null, [action, size].filter(Boolean).join(' ')].filter(Boolean).join(' · ')}
          aria-describedby={`${introId}-${quality}`} disabled={working || enabled} onClick={() => void install(quality)}>
          <span className="transcription-choice-copy"><strong>{label}{recommended && <em>推荐</em>}</strong>
            <span id={`${introId}-${quality}`}>{detail}</span></span>
          <span className="transcription-choice-action"><strong>{action}</strong>{size && <small>{size}</small>}</span>
        </button>
      })}
    </div>
  </div>

  function localField(field: typeof fields[number]) {
    const usesBundled = field.key === 'executable' && bundled && (!custom.executable || custom.executable === bundled)
    return <div className="transcription-field">
      <span>{field.label}</span>
      <div className="transcription-file">
        <span title={custom[field.key] ?? undefined}>{usesBundled ? '内置 whisper.cpp' :
          fileName(custom[field.key]) ?? field.placeholder}</span>
        {field.key === 'executable' && bundled && !usesBundled && <button type="button" className="secondary-button" disabled={working}
          onClick={() => setDraft({ ...custom, executable: null })}>用内置程序</button>}
        <button type="button" className="secondary-button" aria-label={'选择' + field.label} disabled={working}
          onClick={() => void choose(field)}>{custom[field.key] ? '更换' : '选择文件'}</button>
      </div>
    </div>
  }

  return <fieldset className="transcription-settings" disabled={disabled || picking}
    aria-label={inline ? '语音转写' : undefined}>
    {!inline && <legend>语音转写</legend>}
    <div className="transcription-start" data-ready={configured}>
      <span className="transcription-start-icon"><Icon name={configured ? 'check' : 'audio'} /></span>
      <div>
        <h3 aria-live="polite">{configured ? <>语音转写已启用{active ? ` · ${qualities[active].label}` : setup ? ' · 本地配置' : ''}</> :
          '为音视频生成字幕和文字稿'}</h3>
        <p id={introId} className="transcription-hint">{configured ? '录音和视频在本机处理。' : bundled ?
          '首次使用请选择转写质量。下载一次，以后就可以离线转写。' :
          '启用后可以在本机转写。'}</p>
        {configured && setup && !active && <p className="transcription-model-name" title={value.model ?? undefined}>{fileName(value.model)}</p>}
      </div>
    </div>
    {configured && mediaActions?.(working, true)}
    {showEnableButton && <button className="primary-button transcription-open" type="button" disabled={working}
      aria-expanded={false} aria-controls={qualityId} onClick={() => setChoosingQuality(true)}>
      <Icon name="audio" />启用语音转写
    </button>}
    {configurationError && <p className="dialog-error" role="alert">
      已保存的转写组件无法使用。{bundled ? '可重新选择质量，或选择电脑上的模型。' : '请重新选择本地程序和模型。'}
    </p>}
    {configured && choices ? <details className="transcription-quality-settings">
      <summary>更换转写质量</summary>
      {choices}
    </details> : choices}
    {!setup && !setupFailed && <p className="transcription-hint" role="status">正在检查转写组件…</p>}
    {setupFailed && <p className="dialog-error" role="status">暂时无法读取转写状态，正在重试。</p>}
    {setup && !bundled && !configurationError && !configured && <p className="transcription-hint">
      未找到内置转写程序。可以选择电脑上的转写程序和模型。
    </p>}
    {downloading && <div className="transcription-progress">
      <span role="status">{progress?.checking ? (percent === 100 ? '正在校验下载文件…' : '正在检查已有模型…') : progress ?
        `正在下载${qualities[progress.quality].label}模型 · ${percent}% · ${downloadSize(progress.downloaded)} / ${downloadSize(progress.total)}` :
        '正在准备模型…'}</span>
      <button type="button" className="secondary-button" disabled={!progress || cancelling}
        onClick={() => void cancel()}>{cancelling ? '正在暂停…' : '暂停下载'}</button>
      <progress aria-label="转写模型下载进度" max={progress?.total} value={progress?.checking ? undefined : progress?.downloaded} />
    </div>}
    {displayedError && <div className="transcription-download-error">
      <p className="dialog-error" role="alert">{displayedError}</p>
      {failedDownload?.downloadUrl && <button className="secondary-button" type="button" disabled={working}
        onClick={() => void openModelDownload(failedDownload.downloadUrl)}>
        {openingDownload ? '正在打开浏览器…' : `在浏览器下载${qualities[failedDownload.quality].label}模型`}
      </button>}
    </div>}
    {feedback && !working && <p className="transcription-hint" role="status">{feedback}</p>}
    {configured && showPreferences && <label className="transcription-language">默认转写语言
      <select disabled={working} value={value.language} onChange={event => void apply({
        ...value, language: event.currentTarget.value as TranscriptionLanguage,
      }, '已保存默认语言。')}>
        <option value="auto">自动识别</option>
        <option value="zh">中文</option>
        <option value="en">英语</option>
      </select>
    </label>}
    {bundled && <div className="transcription-local">
      <button type="button" className="secondary-button" disabled={working}
        onClick={() => void choose(fields[0], true)}><Icon name="folder" tiny />使用本地模型</button>
      {!configured && <span className="transcription-hint">已经下载过模型？可以直接选用。</span>}
    </div>}
    <details className="transcription-custom">
      <summary>{setup && !bundled && !configured ? '选择本地程序和模型' : '高级配置'}</summary>
      <p className="transcription-hint">选择 whisper-cli 程序和兼容的模型文件。{bundled && '程序默认使用内置版本。'}</p>
      {localField(fields[0])}
      {localField(fields[1])}
      <div className="transcription-custom-actions">
        <button type="button" className="secondary-button" disabled={working || !canApply || !draft}
          onClick={() => void apply(custom, '已启用本地转写配置。')}>{applying ? '正在应用…' : '启用本地配置'}</button>
      </div>
    </details>
    {showPreferences && transcriptionConfigured(value) && <button type="button" className="media-link-button transcription-disable" disabled={working}
      onClick={() => void apply({ ...defaultTranscriptionSettings, language: value.language }, '已停用语音转写。已下载的模型可直接重新启用。')}>停用转写</button>}
    {!configured && mediaActions?.(working, false)}
  </fieldset>
}
