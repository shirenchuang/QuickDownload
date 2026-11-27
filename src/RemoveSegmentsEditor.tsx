import type { ClipRange, MediaItem } from './api'
import { ClipRangeFields } from './ClipEditor'
import { draftRanges, isValidRange, MAX_CLIP_RANGES, parseClipTime } from './clips'
import type { ClipDraft } from './clips'
import { formatClipTime } from './MediaDetails'
import { removalDuration } from './segment-removal'
import { Icon } from './ui'

export function RemoveSegmentsEditor({ item, drafts, ranges, disabled, error, onChange }: {
  item?: MediaItem
  drafts: ClipDraft[]
  ranges: ClipRange[]
  disabled: boolean
  error: string | null
  onChange: (update: (previous: ClipDraft[]) => ClipDraft[]) => void
}) {
  const chapters = item?.chapters ?? []
  const duration = item?.duration
  const blank = (draft: ClipDraft) => !draft.start.trim() && !draft.end.trim()
  const available = drafts.some(blank) || drafts.length < MAX_CLIP_RANGES
  const startDraft = (start: string, end: string) => onChange(previous => {
    const empty = previous.find(blank)
    if (empty) return previous.map(draft => draft.id === empty.id ? { ...draft, start, end } : draft)
    if (previous.length >= MAX_CLIP_RANGES) return previous
    const id = Math.max(-1, ...previous.map(draft => draft.id)) + 1
    return [...previous, { id, start, end }]
  })
  const approximate = ranges.length && !error && typeof duration === 'number' && duration > 0
    ? `预计保留 ${formatClipTime(removalDuration(ranges, duration))}` : null
  const active = draftRanges(drafts).length
  return <details className="clip-editor advanced" open={active > 0 || undefined}>
    <summary><Icon name="clock" tiny />移除片段{active > 0 && <small>{active} 段</small>}</summary>
    <p className="field-hint">用来源视频的时间填写要去掉的部分。其余内容会拼成一个文件，切点处理需要重新编码。</p>
    {chapters.length > 0 && <div className="chapter-removals" role="group" aria-label="要移除的来源章节">
      {chapters.flatMap((chapter, index) => {
        const end = chapter.end ?? chapters[index + 1]?.start ?? duration
        if (end == null || !isValidRange({ start: chapter.start, end })) return []
        const start = formatClipTime(chapter.start)
        const finish = formatClipTime(end)
        const matches = (draft: ClipDraft) => parseClipTime(draft.start) === parseClipTime(start) &&
          parseClipTime(draft.end) === parseClipTime(finish)
        const checked = drafts.some(matches)
        return [<label key={index}>
          <input type="checkbox" checked={checked} disabled={disabled || (!checked && !available)}
            onChange={event => {
              if (event.currentTarget.checked) startDraft(start, finish)
              else onChange(previous => {
                const next = previous.filter(draft => !matches(draft))
                return next.length ? next : [{ id: 0, start: '', end: '' }]
              })
            }} />
          <span>{chapter.title} <small>{start}–{finish}</small></span>
        </label>]
      })}
    </div>}
    <ClipRangeFields drafts={drafts} disabled={disabled}
      onUpdate={(id, change) => onChange(previous => previous.map(draft => draft.id === id ? { ...draft, ...change } : draft))}
      onAdd={() => onChange(previous => [...previous, { id: Math.max(-1, ...previous.map(draft => draft.id)) + 1, start: '', end: '' }])}
      onRemove={id => onChange(previous => {
        const next = previous.filter(draft => draft.id !== id)
        return next.length ? next : [{ id: 0, start: '', end: '' }]
      })} />
    {approximate && <p className="field-hint" role="status">{approximate}</p>}
    {error && <p className="dialog-error" role="alert">{error}</p>}
  </details>
}
