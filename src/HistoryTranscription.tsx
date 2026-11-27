import { useState } from 'react'
import type { OutputTrack } from './api'
import BatchTranscriptionDialog from './BatchTranscriptionDialog'
import type { TranscriptionSettingsValue } from './transcription'
import { Icon } from './ui'

export default function HistoryTranscription({ taskId, name, tracks, hasVideo, settings, locked, onConfigured, onBusyChange }: {
  taskId: string
  name: string
  tracks: OutputTrack[]
  hasVideo: boolean
  settings?: TranscriptionSettingsValue
  locked: boolean
  onConfigured: (settings: TranscriptionSettingsValue) => void
  onBusyChange: (busy: boolean) => void
}) {
  const [open, setOpen] = useState(false)
  return <>
    <button type="button" className="secondary-button" disabled={locked} onClick={() => setOpen(true)}>
      <Icon name="subs" tiny />生成字幕或文字稿
    </button>
    {open && <BatchTranscriptionDialog title="转写成品" tasks={[]} settings={settings}
      reviewedFile={{ source: { taskId, name }, audio: tracks, hasVideo }}
      onConfigured={onConfigured} onClose={() => setOpen(false)} onBusyChange={onBusyChange} />}
  </>
}
