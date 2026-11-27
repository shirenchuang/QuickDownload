import type { OutputSourceReview } from './api'
import { CopyFeedback, useCopyText } from './CopyFeedback'
import { Icon } from './ui'

export function SourceOutputReview({ review }: { review: OutputSourceReview }) {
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
      {truncated && <p className="field-hint">简介较长。可在成品清单中定位完整文件。</p>}
      <button className="secondary-button" type="button" onClick={() => void copy(truncated ? '简介预览' : '简介', description)}>
        <Icon name="clipboard" tiny />{truncated ? '复制简介预览' : '复制简介'}
      </button>
    </section>}
    {!citation && !description?.trim() && <p className="detail-text">文件中没有可预览的来源资料。</p>}
    <CopyFeedback selection={selection} />
  </div>
}
