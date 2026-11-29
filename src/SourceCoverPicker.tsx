import { useState } from 'react'
import { api, message, type MediaItem, type SourceCover } from './api'
import { Icon, Modal, SourceImage } from './ui'
import { RetryTime, useRetryClock } from './RetryTime'
import './source-cover.css'

type Props = {
  item: MediaItem
  selected?: Pick<SourceCover, 'id' | 'signature'>
  disabled?: boolean
  onSelect: (cover: SourceCover | undefined) => void
}

export function SourceCoverPicker({ item, selected, disabled, onSelect }: Props) {
  const [open, setOpen] = useState(false)
  const [working, setWorking] = useState(false)
  const [covers, setCovers] = useState<SourceCover[]>([])
  const [error, setError] = useState('')
  const [retryAt, setRetryAt] = useState<number>()
  const now = useRetryClock([retryAt])

  async function list() {
    setWorking(true)
    setError('')
    setRetryAt(undefined)
    try {
      setCovers(await api.listSourceCovers(item))
    } catch (failure) {
      setCovers([])
      setError(message(failure))
      if (failure && typeof failure === 'object' && 'rateLimitedUntil' in failure &&
        typeof failure.rateLimitedUntil === 'number') setRetryAt(failure.rateLimitedUntil)
    } finally {
      setWorking(false)
    }
  }

  function select(cover: SourceCover | undefined) {
    onSelect(cover)
    setOpen(false)
  }

  return <div className="source-cover-control">
    <button type="button" className="secondary-button" disabled={disabled || working} onClick={() => {
      setOpen(true)
      void list()
    }}><Icon name="video" />{selected ? '更换要保存的封面' : '选择要保存的封面'}</button>
    {selected && <span className="field-hint">已指定封面</span>}
    {open && <Modal title="选择要保存的封面" className="source-cover-panel" onClose={() => setOpen(false)}>
      <p className="source-cover-title" dir="auto">{item.title}</p>
      {working ? <p role="status">正在查询来源封面…</p> : error ? <>
        <p className="dialog-error" role="alert">{error}</p>
        {retryAt !== undefined && retryAt > now && <p className="field-hint"><RetryTime until={retryAt} /></p>}
        <button type="button" className="secondary-button" disabled={retryAt !== undefined && retryAt > now}
          onClick={() => void list()}>重新查询</button>
      </> : covers.length ? <>
        <p className="field-hint">点选一张图片，随本次下载保存。</p>
        <div className="source-cover-grid" role="group" aria-label="可用封面">
          {covers.map(cover => <CoverCard key={cover.id} cover={cover} source={item.url}
            selected={cover.id === selected?.id && cover.signature === selected.signature} onClick={() => select(cover)} />)}
        </div>
      </> : <p role="status">来源没有提供可选封面。</p>}
      {selected && <button type="button" className="batch-link source-cover-reset" onClick={() => select(undefined)}>恢复最佳封面</button>}
    </Modal>}
  </div>
}

function CoverCard({ cover, source, selected, onClick }: { cover: SourceCover; source: string; selected: boolean; onClick: () => void }) {
  return <button type="button" className="source-cover-card" aria-pressed={selected} onClick={onClick}>
    <span className="source-cover-image">
      <SourceImage address={cover.url} source={source} lazy fallback={reason =>
        <span>{reason === 'loading' ? '正在加载…' : '预览不可用'}</span>} />
    </span>
    <span className="source-cover-caption">
      <strong>{cover.width && cover.height ? `${cover.width} × ${cover.height}` : '尺寸未知'}</strong>
      <span>{cover.extension.toUpperCase()}</span>
    </span>
  </button>
}
