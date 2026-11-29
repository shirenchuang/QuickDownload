import { useMemo, useRef, useState } from 'react'
import type { ClipRange, OutputSubtitleReview } from './api'
import { CopyFeedback, useCopyText } from './CopyFeedback'
import { formatClipTime } from './MediaDetails'
import { Icon } from './ui'

const pageSize = 30
const normalize = (text: string) => text.normalize('NFKC').toLocaleLowerCase()

type ClipSelection = { step: 'start' } | { step: 'end'; start: number }

export function SubtitleOutputReview({ review, transcript, source, embedded, onClip, clipLabel = '截取这段' }: {
  review: OutputSubtitleReview
  transcript: boolean
  source?: boolean
  embedded?: boolean
  onClip?: (range: ClipRange) => void
  clipLabel?: string
}) {
  const { selection, copy, clear } = useCopyText()
  const [query, setQuery] = useState('')
  const [page, setPage] = useState(0)
  const [clipSelection, setClipSelection] = useState<ClipSelection>()
  const list = useRef<HTMLOListElement>(null)
  const cues = review.cues
  const terms = normalize(query).trim().split(/\s+/).filter(Boolean)
  const matched = useMemo(() => {
    const terms = normalize(query).trim().split(/\s+/).filter(Boolean)
    return terms.length ? cues?.filter(cue => {
      const text = normalize(cue.text)
      return terms.every(term => text.includes(term))
    }) : cues
  }, [cues, query])
  const count = matched?.length ?? 0
  const pages = Math.ceil(count / pageSize)
  const canPickRange = (source || embedded) && onClip && cues && cues.length > 1 &&
    cues.some(cue => cue.endMillis !== null && cue.endMillis > cue.startMillis)
  const label = terms.length ? '搜索结果' : review.truncated ? '预览文字' : '字幕文字'
  const rawLabel = review.truncated ? '原文预览' : transcript ? '文字稿' : '原文'
  const rawText = <pre className="output-review-text" tabIndex={0} aria-label={transcript ? '文字稿' : '字幕原文'}>
    {review.text || '文件没有可显示的文字。'}
  </pre>

  function turn(next: number) {
    setPage(next)
    list.current?.scrollTo(0, 0)
  }

  return <section className="subtitle-review" aria-label={transcript ? '文字稿预览' : '字幕内容'}>
    {review.truncated && <p className="field-hint">当前预览字幕开头 256 KiB。{source ? '可下载字幕查看完整内容。' :
      embedded ? '可导出内嵌字幕查看完整内容。' : '可定位文件查看完整内容。'}</p>}
    {cues?.length ? <>
      <div className="subtitle-review-search">
        <label className="task-search"><Icon name="search" tiny />
          <input type="search" aria-label="搜索字幕" placeholder="搜索字幕" value={query} onChange={event => {
            setQuery(event.currentTarget.value)
            turn(0)
            clear()
          }} />
        </label>
        <span role="status">{terms.length ? `${count} / ${cues.length} 段匹配` : `${cues.length} 段字幕`}</span>
      </div>
      {canPickRange && <div className="subtitle-review-actions" aria-label="选择字幕片段">
        {clipSelection ? <>
          <span className="field-hint" role="status">{clipSelection.step === 'start' ? '从第一句选择起点。' :
            `已选起点 ${formatClipTime(clipSelection.start / 1000)}，请选择最后一句的结束时间。`}</span>
          <button type="button" className="media-link-button" onClick={() => setClipSelection(undefined)}>取消选取</button>
        </> : <button type="button" className="secondary-button" onClick={() => setClipSelection({ step: 'start' })}>选取多句</button>}
      </div>}
      {count ? <ol className="subtitle-review-cues" ref={list} role="list" aria-label="字幕时间轴" tabIndex={0}>
        {matched?.slice(page * pageSize, (page + 1) * pageSize).map((cue, index) => {
          const start = clipSelection?.step === 'end' ? clipSelection.start : cue.startMillis
          const end = cue.endMillis
          const canEnd = end !== null && cue.startMillis >= start && end > start
          const pickingStart = clipSelection?.step === 'start'
          const action = pickingStart ? '从这里开始' : clipSelection ?
            (source ? '在这里结束并加入' : '在这里结束并截取') : clipLabel
          return <li key={page * pageSize + index}>
            <div className="subtitle-review-cue-heading">
              <span className="subtitle-review-time">
                {formatClipTime(cue.startMillis / 1000)}
                {end !== null && <> – {formatClipTime(end / 1000)}</>}
              </span>
              {onClip && (canEnd || clipSelection) && <button type="button" className="media-link-button"
                disabled={!pickingStart && !canEnd} onClick={() => {
                  if (pickingStart) setClipSelection({ step: 'end', start: cue.startMillis })
                  else if (canEnd) {
                    if (!source) setClipSelection(undefined)
                    onClip({ start: start / 1000, end: end / 1000 })
                  }
                }}><Icon name="clock" tiny />{action}</button>}
            </div>
            <p>{cue.text}</p>
          </li>
        })}
      </ol> : <p className="field-hint subtitle-review-empty">没有匹配的字幕。</p>}
      <div className="subtitle-review-actions">
        {pages > 1 && <nav aria-label="字幕分页">
          <button type="button" className="secondary-button" disabled={page === 0} onClick={() => turn(page - 1)}>上一页</button>
          <span role="status">{page + 1} / {pages} 页</span>
          <button type="button" className="secondary-button" disabled={page + 1 >= pages} onClick={() => turn(page + 1)}>下一页</button>
        </nav>}
        <button type="button" className="secondary-button" disabled={!count}
          onClick={() => void copy(label, matched?.map(cue => cue.text).join('\n') ?? '')}>
          <Icon name="clipboard" tiny />复制{label}
        </button>
      </div>
      <details><summary>{embedded ? '查看字幕文本' : '查看原始文件内容'}</summary>{rawText}</details>
    </> : <>
      {rawText}
      {review.text.trim() && <div className="subtitle-review-actions">
        <button type="button" className="secondary-button" onClick={() => void copy(rawLabel, review.text)}>
          <Icon name="clipboard" tiny />复制{rawLabel}
        </button>
      </div>}
    </>}
    <CopyFeedback selection={selection} />
  </section>
}
