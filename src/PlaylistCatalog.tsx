import { useId, useState } from 'react'
import { api, message, type MediaItem, type PlanExportFormat, type PlaylistPageInfo } from './api'
import { mediaKeywordMatcher } from './batch-metadata'
import { Icon, Modal } from './ui'

export type PlaylistCatalogSnapshot = {
  playlist: PlaylistPageInfo
  items: MediaItem[]
  checked: MediaItem[]
}

export function PlaylistCatalog({ catalog, onClose, onSaved }: {
  catalog: PlaylistCatalogSnapshot
  onClose: () => void
  onSaved: (count: number) => void
}) {
  const scopeId = useId()
  const queryId = useId()
  const formatId = useId()
  const [scope, setScope] = useState<'loaded' | 'checked'>('loaded')
  const [query, setQuery] = useState('')
  const [format, setFormat] = useState<PlanExportFormat>('csv')
  const [includeLinks, setIncludeLinks] = useState(true)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState('')
  const candidates = scope === 'checked' ? catalog.checked : catalog.items
  const matchKeyword = mediaKeywordMatcher(query)
  const items = matchKeyword ? candidates.filter(matchKeyword).sort((first, second) =>
    (first.sourceIndex ?? 0) - (second.sourceIndex ?? 0)) : candidates
  const preview = matchKeyword && items.slice(0, 5)

  async function save() {
    if (saving || !items.length) return
    setSaving(true)
    setError('')
    try {
      const count = await api.exportPlaylistCatalog(catalog.playlist, items, format, includeLinks)
      if (count !== null) onSaved(count)
    } catch (failure) {
      setError(message(failure))
    } finally {
      setSaving(false)
    }
  }

  return <Modal title="导出作品清单" onClose={onClose} closeDisabled={saving}>
    <form className="settings-form playlist-catalog-form" onSubmit={event => { event.preventDefault(); void save() }}>
      <p className="detail-text">{catalog.playlist.title}</p>
      <div className="catalog-field">
        <label htmlFor={scopeId}>导出范围</label>
        <select id={scopeId} value={scope} disabled={saving} onChange={event => setScope(event.target.value as typeof scope)}>
          <option value="loaded">已加载作品（{catalog.items.length} 项）</option>
          <option value="checked" disabled={!catalog.checked.length}>已勾选作品（{catalog.checked.length} 项）</option>
        </select>
      </div>
      <div className="catalog-field">
        <label htmlFor={queryId}>查找作品</label>
        <input id={queryId} type="search" data-autofocus value={query} placeholder="标题、作者或原编号，如 #125"
          disabled={saving} onChange={event => setQuery(event.currentTarget.value)} />
        {preview && <div className="catalog-matches">
          <p role="status" className="field-hint">{preview.length
            ? `匹配 ${items.length} 项${items.length > preview.length ? `，显示前 ${preview.length} 项` : ''}`
            : '范围内没有匹配的已加载作品。'}</p>
          {preview.length > 0 && <ul role="list" aria-label="匹配作品">{preview.map(item =>
            <li key={item.sourceIndex}><span>第 {item.sourceIndex} 项</span><strong dir="auto">{item.title}</strong></li>)}</ul>}
        </div>}
      </div>
      <div className="catalog-field">
        <label htmlFor={formatId}>文件格式</label>
        <select id={formatId} value={format} disabled={saving} onChange={event => setFormat(event.target.value as PlanExportFormat)}>
          <option value="csv">CSV 表格</option>
          <option value="json">来源信息 JSON</option>
        </select>
      </div>
      <label className="checkline"><input type="checkbox" checked={includeLinks} disabled={saving}
        onChange={event => setIncludeLinks(event.target.checked)} />包含可分享的来源链接</label>
      <p className="field-hint">{format === 'csv'
        ? '按作品原编号排序，保留标题、作者、发布日期、时长和已有的互动数据。'
        : '保留列表与作品原编号。包含来源链接时，可用「导入 yt-dlp 来源信息」重新解析。'}</p>
      {error && <p role="alert" className="dialog-error">{error}</p>}
      <div className="dialog-actions">
        <button type="button" className="secondary-button" disabled={saving} onClick={onClose}>取消</button>
        <button type="submit" className="primary-button" disabled={saving || !items.length}>
          <Icon name="tray" />{saving ? '正在导出…' : `导出 ${items.length} 项`}
        </button>
      </div>
    </form>
  </Modal>
}
