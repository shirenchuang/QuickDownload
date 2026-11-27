import { useState } from 'react'
import { chapterSidecarFormats } from './advanced'
import { api, message } from './api'
import type { Chapter, ChapterExportFormat, ChapterTimelineSource } from './api'
import { Icon } from './ui'

export function ChapterExport({ chapters, duration, name, source, locked, onBusyChange }: {
  chapters: Chapter[]
  duration: number | null
  name: string
  source: ChapterTimelineSource
  locked?: boolean
  onBusyChange?: (busy: boolean) => void
}) {
  const [format, setFormat] = useState<ChapterExportFormat>('txt')
  const [saving, setSaving] = useState(false)
  const [saved, setSaved] = useState(false)
  const [error, setError] = useState('')

  async function save() {
    if (saving || locked) return
    setSaving(true)
    setSaved(false)
    setError('')
    onBusyChange?.(true)
    try {
      setSaved(await api.exportChapterTimeline(chapters, duration, name, source, format))
    } catch (failure) {
      setError(message(failure))
    } finally {
      setSaving(false)
      onBusyChange?.(false)
    }
  }

  return <div className="chapter-export">
    <div className="chapter-export-controls">
      <label>保存格式
        <select aria-label="章节保存格式" value={format} disabled={saving || locked} onChange={event => {
          const next = event.currentTarget.value as ChapterExportFormat
          setFormat(next)
          setSaved(false)
          setError('')
        }}>
          {chapterSidecarFormats.map(choice => <option key={choice.id} value={choice.id}>{choice.label}</option>)}
        </select>
      </label>
      <button className="secondary-button" type="button" disabled={saving || locked} onClick={() => void save()}>
        <Icon name="tray" tiny />{saving ? '正在保存…' : '导出章节'}
      </button>
    </div>
    {saved && <p className="field-hint" role="status">已导出 {chapters.length} 个章节。</p>}
    {error && <p className="dialog-error" role="alert">{error}</p>}
  </div>
}
