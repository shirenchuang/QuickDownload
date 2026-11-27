import type { RefObject } from 'react'
import type { LinkTime, MediaItem } from './api'
import type { ClipDraft } from './clips'
import { draftRanges, isValidRange, MAX_CLIP_RANGES, parseClipTime } from './clips'
import { formatClipTime } from './MediaDetails'
import { Icon } from './ui'
import './clip-editor.css'

export function LinkClipSuggestions({ item, drafts, disabled, onChoose }: {
  item: MediaItem
  drafts: ClipDraft[]
  disabled: boolean
  onChoose: (time: LinkTime) => void
}) {
  if (!item.linkTimes?.length || ['is_live', 'is_upcoming', 'post_live'].includes(item.liveStatus ?? '')) return null
  const duration = item.duration !== null && Number.isFinite(item.duration) && item.duration > 0
    ? item.duration : null
  const times = new Map<string, { time: LinkTime; start: string; end: string | null }>()
  for (const time of item.linkTimes) {
    const end = duration === null ? time.end : Math.min(time.end ?? duration, duration)
    if (!Number.isFinite(time.start) || time.start < 0 || (end !== null && !isValidRange({ start: time.start, end }))) continue
    const startLabel = formatClipTime(time.start)
    const endLabel = end === null ? null : formatClipTime(end)
    if (endLabel === startLabel) continue
    times.set(startLabel + ':' + endLabel, { time: { start: time.start, end }, start: startLabel, end: endLabel })
  }
  if (!times.size) return null
  const atLimit = drafts.length >= MAX_CLIP_RANGES && drafts.every(draft => draft.start.trim() || draft.end.trim())
  return <section className="link-clips" aria-label="链接中的时间">
    <strong><Icon name="clock" tiny />链接中的时间</strong>
    <ul>{[...times].map(([key, { time, start, end }]) => {
      const added = drafts.some(draft => parseClipTime(draft.start) === parseClipTime(start) &&
        Object.is(parseClipTime(draft.end), parseClipTime(end ?? '')))
      const range = end === null ? `从 ${start} 开始` : `${start}–${end}`
      return <li key={key}><span>{range}</span>
        <button className="track-action" type="button" disabled={disabled || atLimit || added}
          aria-label={(added ? '已加入片段 ' : '加入片段 ') + range}
          onClick={() => onChoose(time)}>{added ? '已加入' : '加入片段'}</button>
      </li>
    })}</ul>
    {atLimit && <p className="field-hint">每条媒体最多导出 {MAX_CLIP_RANGES} 个片段。</p>}
  </section>
}

type Props = {
  detailRef: RefObject<HTMLDetailsElement | null>
  open: boolean
  drafts: ClipDraft[]
  fast: boolean
  audio?: boolean
  sourceAudio?: boolean
  disabled: boolean
  onOpen: (open: boolean) => void
  onUpdate: (id: number, update: Partial<Pick<ClipDraft, 'start' | 'end'>>) => void
  onAdd: () => void
  onRemove: (id: number) => void
  onFast: (fast: boolean) => void
}

export function ClipEditor({ detailRef, open, drafts, fast, audio, sourceAudio, disabled, onOpen, onUpdate, onAdd, onRemove, onFast }: Props) {
  const count = draftRanges(drafts).length
  return <details ref={detailRef} className="clip-editor advanced" open={open} onToggle={event => onOpen(event.currentTarget.open)}>
    <summary>截取片段{count > 0 && <small>{count} 个片段</small>}</summary>
    <ClipRangeFields drafts={drafts} disabled={disabled} onUpdate={onUpdate} onAdd={onAdd} onRemove={onRemove} />
    <label className="clip-edge-mode">截取方式
      <select value={fast ? 'fast' : 'accurate'} onChange={event => onFast(event.currentTarget.value === 'fast')} disabled={disabled}>
        <option value="accurate">精确截取</option>
        <option value="fast">快速截取</option>
      </select>
    </label>
    <p className="field-hint">{sourceAudio ? '当前格式使用快速截取。切换至精确截取时，格式会改为 WAV。' : fast ?
      (audio ? '快速截取按音频帧，成品起止可能略有偏移。' : '快速截取按关键帧，成片起止可能偏移。')
      : '精确截取会重新编码片段，处理时间可能更长。'}</p>
    {count > 1 && <p className="field-hint">按此顺序分别保存，文件名自动编号。</p>}
  </details>
}

export function ClipRangeFields({ drafts, disabled, onUpdate, onAdd, onRemove }: Pick<Props, 'drafts' | 'disabled' | 'onUpdate' | 'onAdd' | 'onRemove'>) {
  return <>
    <div className="clip-list">
      {drafts.map((draft, index) => {
        const [range] = draftRanges([draft])
        const invalid = !!range && !isValidRange(range)
        return <fieldset className="clip-row" key={draft.id} data-clip-id={draft.id} disabled={disabled}>
          <legend>片段 {index + 1}</legend>
          <div className="clip-fields">
            <label>开始时间<input name="clip-start" value={draft.start} onChange={event => onUpdate(draft.id, { start: event.currentTarget.value })} placeholder="0:00" aria-invalid={invalid || undefined} /></label>
            <label>结束时间<input name="clip-end" value={draft.end} onChange={event => onUpdate(draft.id, { end: event.currentTarget.value })} placeholder="2:30" aria-invalid={invalid || undefined} /></label>
            <button className="icon-button" type="button" onClick={() => onRemove(draft.id)}
              aria-label={'移除片段 ' + (index + 1)} title="移除片段">
              <Icon name="x" tiny />
            </button>
          </div>
        </fieldset>
      })}
    </div>
    <button type="button" className="secondary-button clip-add" onClick={onAdd}
      disabled={disabled || drafts.length >= MAX_CLIP_RANGES}
      title={drafts.length >= MAX_CLIP_RANGES ? '每条媒体最多设置 ' + MAX_CLIP_RANGES + ' 个片段' : undefined}>
      <Icon name="plus" tiny /> 添加片段
    </button>
  </>
}
