import { useMemo, useRef, useState } from 'react'
import type { ClipRange, OutputSubtitleReview } from './api'
import { CopyFeedback, useCopyText } from './CopyFeedback'
import { formatClipTime } from './MediaDetails'
import { Icon } from './ui'

const pageSize = 30
const normalize = (text: string) => text.normalize('NFKC').toLocaleLowerCase()

export function SubtitleOutputReview({ review, transcript, source, onClip }: {
  review: OutputSubtitleReview
  transcript: boolean
  source?: boolean
  onClip?: (range: ClipRange) => void
}) {
  const { selection, copy, clear } = useCopyText()
  const [query, setQuery] = useState('')
  const [page, setPage] = useState(0)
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
    {review.truncated && <p className="field-hint">当前预览字幕开头 256 KiB。{source ? '可下载字幕查看完整内容。' : '可定位文件查看完整内容。'}</p>}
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
      {count ? <ol className="subtitle-review-cues" ref={list} role="list" aria-label="字幕时间轴" tabIndex={0}>
        {matched?.slice(page * pageSize, (page + 1) * pageSize).map((cue, index) => <li key={page * pageSize + index}>
          <div className="subtitle-review-cue-heading">
            <span className="subtitle-review-time">
              {formatClipTime(cue.startMillis / 1000)}
              {cue.endMillis !== null && <> – {formatClipTime(cue.endMillis / 1000)}</>}
            </span>
            {onClip && cue.endMillis !== null && cue.endMillis > cue.startMillis &&
              <button type="button" className="media-link-button" onClick={() => {
                if (cue.endMillis !== null) onClip({ start: cue.startMillis / 1000, end: cue.endMillis / 1000 })
              }}><Icon name="clock" tiny />截取这段</button>}
          </div>
          <p>{cue.text}</p>
        </li>)}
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
      <details><summary>查看原始文件内容</summary>{rawText}</details>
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
