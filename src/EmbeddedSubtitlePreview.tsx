import { useState } from 'react'
import { api, message } from './api'
import type { ClipRange, OutputSubtitleReview, OutputTrack, PreviewedSubtitleTrack } from './api'
import { SubtitleOutputReview } from './SubtitleOutputReview'
import { Icon } from './ui'
import './embedded-track-export.css'

export function EmbeddedSubtitlePreview({ taskId, name, tracks, locked, expanded, onClip }: {
  taskId: string
  name: string
  tracks: OutputTrack[]
  locked: boolean
  expanded: boolean
  onClip?: (range: ClipRange, track: PreviewedSubtitleTrack) => void
}) {
  const [track, setTrack] = useState(() => (tracks.find(track => track.default) ?? tracks[0]).index)
  const [loading, setLoading] = useState(false)
  const [review, setReview] = useState<OutputSubtitleReview & { selection: PreviewedSubtitleTrack }>()
  const [error, setError] = useState('')

  async function preview() {
    setReview(undefined)
    setError('')
    setLoading(true)
    try {
      setReview(await api.previewEmbeddedSubtitle(taskId, name, track))
    } catch (failure) {
      setError(message(failure))
    } finally {
      setLoading(false)
    }
  }

  return <details className="embedded-track-export" open={expanded || undefined}>
    <summary><Icon name="subs" tiny />预览内嵌字幕</summary>
    <div className="embedded-track-body">
      <div className="embedded-track-controls">
        <label className="embedded-subtitle-preview-track">字幕轨
          <select value={track} disabled={loading || locked} onChange={event => {
            setTrack(Number(event.currentTarget.value))
            setReview(undefined)
            setError('')
          }}>
            {tracks.map(track => <option key={track.index} value={track.index}>
              {[`第 ${track.index + 1} 轨`, track.language || '未标注语言', track.title, track.default && '默认']
                .filter(Boolean).join(' · ')}
            </option>)}
          </select>
        </label>
        <button className="secondary-button" type="button" disabled={loading || locked} onClick={() => void preview()}>
          {review || error ? '重新读取' : '读取字幕'}
        </button>
      </div>
      {loading && <p className="field-hint" role="status">正在读取字幕…</p>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
      {review && <SubtitleOutputReview review={review} transcript={false} embedded
        onClip={onClip && !locked && review.selection ? range => onClip(range, review.selection) : undefined} />}
    </div>
  </details>
}
