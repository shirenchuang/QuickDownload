import { useState } from 'react'
import { advancedDefaults } from './advanced'
import { api, message } from './api'
import type { DownloadOptions, EnqueueResult, MediaItem, Task } from './api'
import { clipRanges } from './clips'
import { defaultOptions } from './Presets'
import { hasSelectedSubtitles, SubtitlePicker } from './SubtitlePicker'
import type { SubtitleOptions } from './SubtitlePicker'
import { subtitleOutputLabel } from './subtitle-formats'
import { subtitleLanguageCode } from './subtitle-preference'
import { Icon, Modal } from './ui'

function recordedLive(task: Task) {
  const { item, options } = task
  return item.liveStatus === 'is_live' || item.liveStatus === 'is_upcoming' ||
    Boolean(options.recordLive || options.liveLimitSeconds || options.advanced?.liveFromStart ||
      options.advanced?.waitForVideo != null)
}

function changedTimeline(task: Task) {
  const { options } = task
  return recordedLive(task) || clipRanges(options).length > 0 || Boolean(
    options.removeRanges?.length || options.hlsSections?.length || options.advanced?.splitChapters ||
    options.advanced?.chapterFilter || options.advanced?.removeChapters || options.advanced?.sponsorRemove?.length,
  )
}

export function canRecoverDownloadAttachments(task: Task) {
  const missing = task.missingAttachments ?? []
  return task.status === 'done' && (missing.includes('cover') || missing.includes('description') ||
    (!recordedLive(task) && (missing.includes('subtitle') || missing.includes('embeddedSubtitles'))))
}

function recoverySubtitleSelection(task: Task, showVideo: boolean): SubtitleOptions {
  const { subtitleLanguage, subtitleTracks, subtitlePreference } = task.options
  const missing = task.missingSubtitleTracks
  if (!showVideo && missing?.length) {
    if (missing.every(track => track.automatic !== undefined)) {
      return {
        subtitleLanguage: null,
        subtitleTracks: missing.map(track => ({ id: track.id, automatic: track.automatic === true })),
      }
    }
    if (subtitlePreference?.mode === 'each') {
      const languages = [...new Set(missing.flatMap(track => subtitleLanguageCode(track.id) ?? []))]
      if (languages.length) return {
        subtitleLanguage: null,
        subtitlePreference: { ...subtitlePreference, languages, fallback: 'required' },
      }
    }
  }
  return { subtitleLanguage, subtitleTracks, subtitlePreference }
}

export default function RecoverDownloadAttachments({ task, onClose, onAdded, onOpenTask }: {
  task: Task
  onClose: () => void
  onAdded: (result: EnqueueResult) => void
  onOpenTask: (id: string) => void
}) {
  const { options, destination } = task
  const missing = task.missingAttachments ?? []
  const subtitleMissing = missing.includes('subtitle')
  const embeddedMissing = missing.includes('embeddedSubtitles')
  const timingChanged = changedTimeline(task)
  const showSubtitleFile = subtitleMissing && !timingChanged
  const showVideo = !recordedLive(task) && (embeddedMissing || (subtitleMissing && timingChanged))
  const showFiles = showSubtitleFile || missing.includes('cover') || missing.includes('description')
  const canTranscribe = options.mode === 'video' || options.mode === 'audio' ||
    (options.mode === 'pack' && options.packVideo)
  const [subtitle, setSubtitle] = useState(showSubtitleFile)
  const [cover, setCover] = useState(missing.includes('cover'))
  const [description, setDescription] = useState(missing.includes('description'))
  const [selection, setSelection] = useState(() => recoverySubtitleSelection(task, showVideo))
  const [item, setItem] = useState<MediaItem>()
  const [busy, setBusy] = useState<'source' | 'files' | 'video'>()
  const [error, setError] = useState('')
  const [existingTask, setExistingTask] = useState<string>()
  const sourceHasSubtitles = Boolean(item?.subtitles.some(track => track.id !== 'live_chat'))
  const canDownloadSubtitles = Boolean(item && sourceHasSubtitles && hasSelectedSubtitles(item, selection))
  const addSubtitle = subtitle && canDownloadSubtitles
  const sourceIsLive = item?.liveStatus === 'is_live' || item?.liveStatus === 'is_upcoming'

  async function checkSource() {
    setBusy('source')
    setError('')
    setExistingTask(undefined)
    setItem(undefined)
    try {
      const report = await api.batchMediaDetails([{ ...task.item, isFlat: true }])
      const refreshed = report.items[0]
      if (!refreshed) throw new Error(report.warnings[0] || '暂时无法读取来源，请稍后再试。')
      setItem(refreshed)
    } catch (failure) {
      setError(message(failure))
    } finally {
      setBusy(undefined)
    }
  }

  async function add(kind: 'files' | 'video') {
    if (!item) return
    setBusy(kind)
    setError('')
    setExistingTask(undefined)
    const advanced = options.advanced
    const recipe: DownloadOptions = kind === 'video' ? {
      ...options, ...selection,
      transcribeFallback: false,
      afterDownloadTranscription: undefined,
    } : {
      ...defaultOptions, ...selection, mode: 'pack',
      packVideo: false, packSubtitles: addSubtitle, packCover: cover, packDescription: description,
      subtitleFormat: options.subtitleFormat,
      subtitleSourceFormats: options.subtitleSourceFormats,
      advanced: {
        ...advancedDefaults,
        filenameStyle: advanced?.filenameStyle ?? null, filenameTemplate: advanced?.filenameTemplate,
        filenameReplacements: advanced?.filenameReplacements, filenameStemLimit: advanced?.filenameStemLimit,
        asciiFilenames: advanced?.asciiFilenames, taskFolderStyle: advanced?.taskFolderStyle,
        fileTime: advanced?.fileTime,
        thumbnailSelection: cover ? advanced?.thumbnailSelection ?? null : null,
        thumbnailFormat: cover ? advanced?.thumbnailFormat ?? null : null,
        thumbnailChoice: cover ? advanced?.thumbnailChoice : undefined,
      },
    }

    try {
      const result = await api.enqueueAttachmentRecovery(task.id, item, recipe)
      if (result.added) onAdded(result)
      else if (result.skipped[0]?.existingTaskId) setExistingTask(result.skipped[0].existingTaskId)
      else setError('任务未能加入队列，请稍后再试。')
    } catch (failure) {
      setError(message(failure))
    } finally {
      setBusy(undefined)
    }
  }

  return <Modal title="补下载附件" className="task-output-dialog" onClose={onClose} closeDisabled={Boolean(busy)}>
    <p className="detail-name">{task.item.title}</p>
    {destination && <p className="output-directory" title={destination}>保存位置 · {destination}</p>}
    {!item && <p className="detail-text">先检查来源当前能提供哪些字幕和附件。</p>}
    {item && <>
      {showFiles && <>
        <p className="detail-text">补下载进度和文件可从原成品详情查看。</p>
        <div className="attachment-recovery-choices" role="group" aria-label="选择要补下载的附件">
          {showSubtitleFile && <label className="checkline">
            <input type="checkbox" checked={subtitle && sourceHasSubtitles} disabled={!sourceHasSubtitles || Boolean(busy)}
              onChange={event => setSubtitle(event.target.checked)} />
            {subtitleOutputLabel(options.subtitleFormat)}
          </label>}
          {missing.includes('cover') && <label className="checkline">
            <input type="checkbox" checked={cover} disabled={Boolean(busy)} onChange={event => setCover(event.target.checked)} />封面
          </label>}
          {missing.includes('description') && <label className="checkline">
            <input type="checkbox" checked={description} disabled={Boolean(busy)}
              onChange={event => setDescription(event.target.checked)} />简介
          </label>}
        </div>
      </>}
      {showVideo && <p className="detail-text">{embeddedMissing
        ? '另存带字幕视频会重新下载视频，并保留原任务的画质和时间设置。'
        : '原视频调整过时间轴。另存带字幕视频会按原任务的时间设置对齐字幕。'}</p>}
      {(showSubtitleFile || showVideo) && (sourceHasSubtitles
        ? <>
          <SubtitlePicker items={[item]} options={selection} disabled={Boolean(busy)} onChange={value => {
            setSelection(value)
            setExistingTask(undefined)
            setError('')
          }} />
          {!canDownloadSubtitles && <p className="output-notice" role="status">原选字幕当前不可用。请在「字幕语言」选择可用字幕。</p>}
        </>
        : <p className="output-notice" role="status">来源当前没有可下载的字幕。{canTranscribe && '可以从原成品发起语音转写。'}</p>)}
    </>}
    {error && <p className="dialog-error" role="alert">{error}</p>}
    {existingTask && <p className="detail-text" role="status">已有相同的附件任务。 <button
      type="button" className="media-link-button" onClick={() => onOpenTask(existingTask)}>查看已有任务</button></p>}
    <div className="dialog-actions attachment-recovery-actions">
      <button className={item ? 'secondary-button' : 'primary-button'} type="button" disabled={Boolean(busy)}
        onClick={() => void checkSource()}><Icon name="retry" tiny />{busy === 'source' ? '正在检查…' : item ? '重新检查来源' : '检查来源'}</button>
      {item && showVideo && <button className="secondary-button" type="button"
        disabled={Boolean(busy) || !canDownloadSubtitles || sourceIsLive}
        onClick={() => void add('video')}>{busy === 'video' ? '正在加入…' : '另存带字幕视频'}</button>}
      {item && showFiles &&
        <button className="primary-button" type="button" disabled={Boolean(busy) || !(addSubtitle || cover || description)}
          onClick={() => void add('files')}><Icon name="tray" tiny />{busy === 'files' ? '正在加入…' : '加入附件下载'}</button>}
    </div>
  </Modal>
}
