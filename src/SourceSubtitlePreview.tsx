import { useEffect, useState } from 'react'
import { api, message, rateLimitedUntil } from './api'
import type { ClipRange, MediaItem, OutputSubtitleReview, Subtitle, SubtitleChoice } from './api'
import { RetryTime, useRetryClock } from './RetryTime'
import { SubtitleOutputReview } from './SubtitleOutputReview'
import type { SubtitleFormat } from './subtitle-formats'
import { Modal } from './ui'
import './batch-media.css'
import './task-outputs.css'

export type SourceSubtitleClip = {
  label: string
  subtitleFormat?: SubtitleFormat
  add: (range: ClipRange, subtitle?: SubtitleChoice) => string | undefined
}

export default function SourceSubtitlePreview({ item, track, clip, onClose }: {
  item: MediaItem
  track: Subtitle
  clip?: SourceSubtitleClip
  onClose: () => void
}) {
  const [attempt, setAttempt] = useState(0)
  const [review, setReview] = useState<OutputSubtitleReview>()
  const [failure, setFailure] = useState<{ text: string; until?: number }>()
  const [clipError, setClipError] = useState<string>()
  const [saveSubtitle, setSaveSubtitle] = useState(false)
  const now = useRetryClock([failure?.until])
  const until = failure?.until
  const coolingDown = until !== undefined && until > now
  const label = track.label || track.id

  useEffect(() => {
    let active = true
    void api.previewSourceSubtitle(item, { id: track.id, automatic: track.automatic }).then(result => {
      if (active) setReview(result)
    }, error => {
      if (active) setFailure({ text: message(error), until: rateLimitedUntil(error) })
    })
    return () => { active = false }
  }, [item, track.id, track.automatic, attempt])

  return <Modal title="预览来源字幕" className="batch-media-dialog" onClose={onClose}>
    <div className="batch-media-body">
      <p className="detail-name">{item.title}</p>
      <p className="field-hint">{label} · {track.automatic ? '自动字幕' : '人工字幕'}</p>
      {clip?.subtitleFormat && review?.cues?.some(cue => cue.endMillis !== null && cue.endMillis > cue.startMillis) &&
        <label className="checkline">
          <input type="checkbox" checked={saveSubtitle} onChange={event => setSaveSubtitle(event.currentTarget.checked)} />
          将片段字幕设为此轨 · 独立 {clip.subtitleFormat.toUpperCase()} 文件
        </label>}
      {clipError && <p className="dialog-error" role="alert">{clipError}</p>}
      {review ? <SubtitleOutputReview review={review} transcript={false} source clipLabel={clip?.label}
        onClip={clip && (range => {
          const subtitle = saveSubtitle && clip.subtitleFormat ? { id: track.id, automatic: track.automatic } : undefined
          const error = clip.add(range, subtitle)
          if (error) setClipError(error)
          else onClose()
        })} /> :
        failure ? <>
          <p className="dialog-error" role="alert">{failure.text}</p>
          {coolingDown && <p className="field-hint" role="status"><RetryTime until={until} /></p>}
        </> : <p className="field-hint" role="status">正在读取这条字幕…</p>}
    </div>
    <div className="dialog-actions">
      {failure && <button type="button" className="primary-button" disabled={coolingDown} onClick={() => {
        setFailure(undefined)
        setAttempt(previous => previous + 1)
      }}>重新读取</button>}
      <button type="button" className="secondary-button" onClick={onClose}>返回下载选项</button>
    </div>
  </Modal>
}
