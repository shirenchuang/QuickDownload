import { useState } from 'react'
import { api, message, type OutputSourceReview } from './api'
import { CopyFeedback, useCopyText } from './CopyFeedback'
import { trackDescription } from './plan-media'
import { SavedComments } from './SavedComments'
import { Icon } from './ui'

export function SourceOutputReview({ review, embedded = false }: { review: OutputSourceReview; embedded?: boolean }) {
  const { selection, copy } = useCopyText()
  const title = review.kind === 'source' ? review.title : null
  const rows = review.kind === 'source' ? [
    { label: '作者', value: review.author },
    { label: '发布日期', value: review.publishedOn },
    { label: '来源标注许可', value: review.license },
    { label: review.url ? '来源链接' : '来源网站', value: review.url ?? review.website },
  ] : []
  const fields = rows.filter(row => row.value)
  const citation = [title, ...fields.map(row => row.label + ' ' + row.value)].filter(Boolean).join('\n')
  const description = review.kind === 'source' ? review.description : review.text
  const truncated = review.kind === 'source' ? review.descriptionTruncated : review.truncated
  const tracks = review.kind === 'source' ? review.selectedTracks?.map(trackDescription) ?? [] : []

  return <div className="source-review">
    {citation && <section className="source-credit" aria-label="来源引用">
      {title && <h3>{title}</h3>}
      {fields.length > 0 && <dl>{fields.map(({ label, value }) => <div key={label}>
        <dt>{label}</dt>
        <dd>{value}</dd>
      </div>)}</dl>}
      <button className="secondary-button" type="button" onClick={() => void copy('来源引用', citation)}>
        <Icon name="clipboard" tiny />复制来源引用
      </button>
    </section>}
    {description?.trim() && <section className="source-description" aria-label="来源简介">
      {review.kind === 'source' && <h3>简介</h3>}
      <div className="output-review-text" tabIndex={0} aria-label="简介正文">{description}</div>
      {truncated && <p className="field-hint">{embedded ? '简介较长，可另存原始 JSON 查看全文。' : '简介较长。可在成品清单中定位完整文件。'}</p>}
      <button className="secondary-button" type="button" onClick={() => void copy(truncated ? '简介预览' : '简介', description)}>
        <Icon name="clipboard" tiny />{truncated ? '复制简介预览' : '复制简介'}
      </button>
    </section>}
    {tracks.length > 0 && <details className="media-detail output-chapters">
      <summary><span><Icon name="list" tiny />来源记录中的选轨</span><Icon name="chevron" tiny /></summary>
      <ol className="output-review-tracks saved-source-tracks" aria-label="来源记录中的选轨" role="list">
        {tracks.map((track, index) => <li key={index}><span>{track}</span></li>)}
      </ol>
      <button className="secondary-button" type="button" onClick={() => void copy('选轨记录', tracks.join('\n'))}>
        <Icon name="clipboard" tiny />复制选轨记录
      </button>
    </details>}
    {!citation && !description?.trim() && !tracks.length && <p className="detail-text">文件中没有可预览的来源资料。</p>}
    <CopyFeedback selection={selection} />
  </div>
}

export function EmbeddedSourceOutputReview({ taskId, name, locked, onBusyChange }: {
  taskId: string; name: string; locked: boolean; onBusyChange: (busy: boolean) => void
}) {
  const [review, setReview] = useState<OutputSourceReview>()
  const [reading, setReading] = useState(false)
  const [saving, setSaving] = useState(false)
  const [saved, setSaved] = useState(false)
  const [error, setError] = useState('')

  async function read() {
    if (reading) return
    setReading(true)
    setError('')
    try {
      setReview(await api.previewEmbeddedSource(taskId, name))
    } catch (failure) {
      setError(message(failure))
    } finally {
      setReading(false)
    }
  }

  async function save() {
    if (saving || locked) return
    setSaving(true)
    setSaved(false)
    setError('')
    onBusyChange(true)
    try {
      setSaved(await api.exportEmbeddedSource(taskId, name))
    } catch (failure) {
      setError(message(failure))
    } finally {
      setSaving(false)
      onBusyChange(false)
    }
  }

  return <details className="media-detail output-chapters" onToggle={event => {
    if (event.currentTarget.open && !review && !error) void read()
  }}>
    <summary><span><Icon name="link" tiny />内嵌来源资料</span><Icon name="chevron" tiny /></summary>
    {reading && <p className="detail-text" role="status">正在读取内嵌来源资料…</p>}
    {review && <>
      <SourceOutputReview review={review} embedded />
      <p className="field-hint">原始 JSON 可重新导入，可能包含来源站点返回的地址和请求信息。</p>
      <button className="secondary-button" type="button" disabled={locked || saving} onClick={() => void save()}>
        <Icon name="tray" tiny />{saving ? '正在另存…' : '另存原始 JSON…'}
      </button>
      <SavedComments taskId={taskId} name={name} locked={locked || saving} onBusyChange={onBusyChange} />
    </>}
    {saved && <p className="field-hint" role="status">已另存来源信息 JSON。</p>}
    {error && <p className="dialog-error" role="alert">{error}</p>}
    {error && !review && <button className="secondary-button" type="button" disabled={reading || locked} onClick={() => void read()}>重新读取</button>}
  </details>
}
