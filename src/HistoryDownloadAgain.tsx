import { useState } from 'react'
import { api, mediaIdentity } from './api'
import type { EnqueueResult, MediaItem, SourceTrackDescription, Task } from './api'
import { advancedDefaults } from './advanced'
import DownloadPreview from './DownloadPreview'
import type { EnqueueDraft } from './DownloadPreview'
import { DownloadPlanEditor } from './Inspector'
import type { DownloadEditorContext } from './Inspector'
import type { RestoredTrackRecipe } from './MediaDetails'

export type RestoredSourceSelection = { item: MediaItem; recipe: RestoredTrackRecipe; tracks: SourceTrackDescription[] }

export default function HistoryDownloadAgain({ task, editorContext, onPlanAdded, onClose, restoredSelection }: {
  task: Task
  editorContext: DownloadEditorContext
  onPlanAdded: (result: EnqueueResult, planned: boolean) => void
  onClose: () => void
  restoredSelection?: RestoredSourceSelection
}) {
  const [draft, setDraft] = useState<EnqueueDraft>(() => {
    const options = { ...task.options }
    if (task.skippedFragments) options.transfer = { ...options.transfer, fragmentPolicy: 'abort', hlsDownloader: 'native' }
    if (restoredSelection) {
      const { selector, videoMultistreams, audioMultistreams, silent } = restoredSelection.recipe
      options.advanced = { ...advancedDefaults, ...options.advanced, formatSelector: selector, videoMultistreams, audioMultistreams }
      if (silent) options.allowSilentVideo = true
    }
    return { items: [restoredSelection?.item ?? task.item], options,
      preferences: { destinationOverride: task.destination || undefined } }
  })
  const [preview, setPreview] = useState(Boolean(restoredSelection))
  const [focus, setFocus] = useState<'audio'>()

  if (!preview) {
    return <DownloadPlanEditor context={editorContext} draft={draft} fromHistory focus={focus}
      onClose={onClose} onApply={next => {
        setDraft(next)
        setFocus(undefined)
        setPreview(true)
      }} />
  }

  const advanced = draft.options.advanced
  const recipe = restoredSelection?.recipe
  const stillMatched = recipe && draft.options.mode === task.options.mode && draft.options.packVideo === task.options.packVideo &&
    advanced?.formatSelector === recipe.selector && Boolean(advanced.audioMultistreams) === recipe.audioMultistreams &&
    Boolean(advanced.videoMultistreams) === recipe.videoMultistreams
  return <DownloadPreview draft={draft} context={editorContext} saveCopy
    onClose={() => restoredSelection ? onClose() : setPreview(false)}
    onItemsChange={items => setDraft(current => ({ ...current, items }))}
    onPreferencesChange={preferences => setDraft(current => ({ ...current, preferences }))}
    onAdjustAudio={() => { setFocus('audio'); setPreview(false) }}
    sourceRestore={restoredSelection && {
      tracks: stillMatched ? restoredSelection.tracks : undefined,
      onEdit: () => setPreview(false),
    }}
    onConfirm={async (allowDuplicate, excluded) => {
      const items = excluded ? draft.items.filter(item => !excluded.has(mediaIdentity(item))) : draft.items
      const result = await api.enqueue(items, draft.options, { ...draft.preferences, allowDuplicate })
      if (!result.added) return false
      onPlanAdded(result, draft.preferences.scheduledAt !== undefined)
      return true
    }} />
}
