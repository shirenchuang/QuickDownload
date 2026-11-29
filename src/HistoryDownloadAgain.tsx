import { useState } from 'react'
import { api, mediaIdentity } from './api'
import type { EnqueueResult, Task } from './api'
import DownloadPreview from './DownloadPreview'
import type { EnqueueDraft } from './DownloadPreview'
import { DownloadPlanEditor } from './Inspector'
import type { DownloadEditorContext } from './Inspector'

export default function HistoryDownloadAgain({ task, editorContext, onPlanAdded, onClose }: {
  task: Task
  editorContext: DownloadEditorContext
  onPlanAdded: (result: EnqueueResult, planned: boolean) => void
  onClose: () => void
}) {
  const [draft, setDraft] = useState<EnqueueDraft>(() => ({
    items: [task.item],
    options: task.skippedFragments ? {
      ...task.options,
      transfer: { ...task.options.transfer, fragmentPolicy: 'abort', hlsDownloader: 'native' },
    } : task.options,
    preferences: { destinationOverride: task.destination || undefined },
  }))
  const [preview, setPreview] = useState(false)
  const [focus, setFocus] = useState<'audio'>()

  if (!preview) {
    return <DownloadPlanEditor context={editorContext} draft={draft} fromHistory focus={focus}
      onClose={onClose} onApply={next => {
        setDraft(next)
        setFocus(undefined)
        setPreview(true)
      }} />
  }

  return <DownloadPreview draft={draft} context={editorContext} saveCopy
    onClose={() => setPreview(false)}
    onItemsChange={items => setDraft(current => ({ ...current, items }))}
    onPreferencesChange={preferences => setDraft(current => ({ ...current, preferences }))}
    onAdjustAudio={() => { setFocus('audio'); setPreview(false) }}
    onConfirm={async (allowDuplicate, excluded) => {
      const items = excluded ? draft.items.filter(item => !excluded.has(mediaIdentity(item))) : draft.items
      const result = await api.enqueue(items, draft.options, { ...draft.preferences, allowDuplicate })
      if (!result.added) return false
      onPlanAdded(result, draft.preferences.scheduledAt !== undefined)
      return true
    }} />
}
