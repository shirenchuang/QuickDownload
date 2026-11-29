import { useState } from 'react'
import { api, message } from './api'
import type { BatchTranscriptionOutput } from './api'
import { isActiveTranscriptionJob, useBackgroundTranscription } from './BackgroundTranscription'
import { Icon } from './ui'
import './embedded-track-export.css'

type VideoMode = NonNullable<BatchTranscriptionOutput['video']>

export function SavedSubtitleVideo({ taskId, original, subtitle, hasTranscriptionAudio, locked, onPlay }: {
  taskId: string
  original: string
  subtitle: string
  hasTranscriptionAudio: boolean
  locked: boolean
  onPlay: (name: string) => Promise<void>
}) {
  const background = useBackgroundTranscription()
  const [mode, setMode] = useState<VideoMode>('softMp4')
  const [jobId, setJobId] = useState<string>()
  const [error, setError] = useState('')
  const job = background.jobs.find(item => item.id === jobId)
  const saved = job?.sources[0]?.files[0]
  const working = job && isActiveTranscriptionJob(job)

  function save() {
    setError('')
    try {
      setJobId(background.saveSubtitleVideo({ taskId, name: original }, subtitle, mode))
    } catch (failure) {
      setError(message(failure))
    }
  }

  async function access(action: 'play' | 'locate') {
    if (!saved) return
    setError('')
    try {
      const name = original.slice(0, original.lastIndexOf('/') + 1) + saved
      await (action === 'play' ? onPlay(name) : api.revealTaskFile(taskId, name))
    } catch (failure) {
      setError(message(failure))
    }
  }

  return <details className="embedded-track-export">
    <summary><Icon name="video" tiny />另存字幕视频</summary>
    <div className="embedded-track-body">
      <p className="field-hint">使用这份字幕生成视频，副本保存在原视频旁，并加入「转写版本」。
        {hasTranscriptionAudio && '视频默认播放转写时选用的音轨。'}</p>
      <div className="embedded-track-controls">
        <label>字幕显示方式
          <select value={mode} disabled={locked || working} onChange={event => setMode(event.currentTarget.value as VideoMode)}>
            <option value="softMp4">软字幕 MP4 · 播放时可开关</option>
            <option value="soft">软字幕 MKV · 保留字幕样式</option>
            <option value="hard">硬字幕 MP4 · 字幕固定显示</option>
          </select>
        </label>
      </div>
      {mode === 'softMp4' && <p className="field-hint">MP4 可能需要转换音视频，并会简化 ASS 或 SSA 字幕样式。</p>}
      {mode === 'hard' && <p className="field-hint">将字幕写入画面，需要重新编码视频。HDR 视频请选择软字幕。</p>}
      <div className="embedded-track-actions">
        <button className="secondary-button" type="button" disabled={locked || background.active} onClick={save}>
          <Icon name="tray" tiny />在后台生成
        </button>
        {job && <button className="media-link-button" type="button" disabled={locked} onClick={() => background.showManual(job.id)}>
          查看生成任务
        </button>}
      </div>
      {working && <p className="field-hint" role="status">字幕视频正在后台生成，可以返回并继续使用客户端。</p>}
      {background.active && !working && <p className="field-hint">已有转写、翻译或字幕生成任务正在处理。</p>}
      {job?.error && <p className="dialog-error" role="alert">{job.error}</p>}
      {saved && <div className="embedded-track-result">
        <p role="status">已保存 {saved}</p>
        <div className="embedded-track-actions">
          <button className="media-link-button" type="button" disabled={locked} onClick={() => void access('play')}>播放副本</button>
          <button className="media-link-button" type="button" disabled={locked} onClick={() => void access('locate')}>定位副本</button>
        </div>
      </div>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
    </div>
  </details>
}
