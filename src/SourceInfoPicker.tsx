import { useRef, useState } from 'react'
import { api, message, rateLimitedUntil, type BatchImport, type RestoredPlaylistPage, type SavedPlaylist, type SourceInfoImport } from './api'
import { playlistPageSize } from './link-analysis'
import { RetryTime, useRetryClock } from './RetryTime'
import './source-info-picker.css'

export type SavedPlaylistRun = {
  playlist: SavedPlaylist
  items: RestoredPlaylistPage['items']
  warnings: string[]
  total: number | null
  rateLimitedUntil?: number
}

export function SourceInfoPicker({ source, existing, disabled, onClose, onAdd, onRestored, onRestoring }: {
  source: SourceInfoImport
  existing: ReadonlySet<string>
  disabled: boolean
  onClose: () => void
  onAdd: (file: BatchImport) => void
  onRestored: (run: SavedPlaylistRun) => void
  onRestoring: (busy: boolean) => void
}) {
  const remaining = Math.max(0, source.limit - existing.size)
  const [search, setSearch] = useState('')
  const [progress, setProgress] = useState<{title: string; checked: number; total: number; stopping: boolean}>()
  const [restoreError, setRestoreError] = useState('')
  const [waiting, setWaiting] = useState<{ url: string; until: number }>()
  const active = useRef<AbortController | null>(null)
  const now = useRetryClock([waiting?.until])
  const [checked, setChecked] = useState<ReadonlySet<string>>(() => {
    const available = source.links.filter(link => !existing.has(link.url))
    const media = available.filter(link => !link.collection)
    return new Set((media.length ? media : available).slice(0, remaining).map(link => link.url))
  })
  const query = search.trim().toLocaleLowerCase()
  const matching = source.links.filter(link => [link.title, link.url, link.fileName]
    .some(field => field?.toLocaleLowerCase().includes(query)))
  const selected = source.links.filter(link => checked.has(link.url) && !existing.has(link.url))
  const candidates = matching.filter(link => !checked.has(link.url) && !existing.has(link.url))
  const canSelect = remaining > selected.length

  function toggle(url: string) {
    setChecked(previous => {
      const next = new Set(previous)
      if (!next.delete(url) && canSelect) next.add(url)
      return next
    })
  }

  async function restore(playlist: SavedPlaylist) {
    if (disabled || active.current) return
    const controller = new AbortController()
    active.current = controller
    const status = { title: playlist.title, checked: 0, total: playlist.entries.length, stopping: false }
    setProgress(status)
    setRestoreError('')
    setWaiting(undefined)
    onRestoring(true)
    const items: RestoredPlaylistPage['items'] = []
    const warnings = new Set<string>()
    const changed: number[] = []
    const missing: number[] = []
    let total: number | null = null
    let until: number | undefined
    let checked = 0
    try {
      while (checked < playlist.entries.length && !controller.signal.aborted && until === undefined) {
        const entries = playlist.entries.slice(checked, checked + playlistPageSize)
        const page = await api.restoreSavedPlaylist(playlist.url, entries)
        items.push(...page.items)
        changed.push(...page.changed)
        const shifted = new Set(page.changed)
        missing.push(...page.missing.filter(position => !shifted.has(position)))
        page.warnings.forEach(warning => warnings.add(warning))
        total = page.total ?? total
        until = page.rateLimitedUntil
        checked += entries.length
        setProgress({ ...status, checked, stopping: controller.signal.aborted })
      }
    } catch (failure) {
      warnings.add(message(failure))
      until = rateLimitedUntil(failure)
    } finally {
      active.current = null
      setProgress(undefined)
      onRestoring(false)
    }
    if (until !== undefined) setWaiting({ url: playlist.url, until })
    const report = (positions: number[], label: string) => {
      if (positions.length) warnings.add(label + ' ' + positions.slice(0, 20).join('、')
        + (positions.length > 20 ? ` 等 ${positions.length} 项` : ''))
    }
    report(changed, '作品已变动的编号')
    report(missing, '未能恢复的编号')
    if (checked < status.total) warnings.add(`还有 ${status.total - checked} 项待核对。`)
    if (items.length) onRestored({ playlist, items, warnings: [...warnings], total, rateLimitedUntil: until })
    else setRestoreError(warnings.size ? [...warnings].join('。') : '这份选集未返回可恢复的作品。')
  }

  if (progress) return <fieldset className="source-info-picker">
    <legend>核对已保存的选集</legend>
    <strong>{progress.title}</strong>
    <p className="field-hint" role="status">已核对 {progress.checked} / {progress.total} 项。
      {progress.stopping ? ' 当前段完成后停止。' : ' 正在读取当前来源。'}</p>
    <div className="source-info-actions">
      <button className="secondary-button" type="button" disabled={progress.stopping} onClick={() => {
        active.current?.abort()
        setProgress({ ...progress, stopping: true })
      }}>停止恢复</button>
    </div>
  </fieldset>

  return <fieldset className="source-info-picker" aria-label="核对来源链接" disabled={disabled}>
    <legend>核对来源链接</legend>
    <p className="field-hint" role="status">{source.fileCount} 个文件 · {source.links.length} 条来源链接
      {source.duplicates > 0 && ` · ${source.duplicates} 条重复`}
      {source.ignored > 0 && ` · ${source.ignored} 项缺少独立来源链接`}
    </p>
    {source.overflow > 0 && <p className="field-hint">另有 {source.overflow} 项超出本次预览范围。</p>}
    {source.savedSelectionLimitReached && <p className="field-hint">本次最多预览 10000 个已保存的编号，可分批选择来源文件。</p>}
    {restoreError && <p className="dialog-error" role="alert">{restoreError}</p>}
    {waiting && waiting.until > now && <p className="field-hint" role="status"><RetryTime until={waiting.until} /></p>}
    {!!source.savedPlaylists?.length && <ul className="source-info-selections" aria-label="已保存的选集">
      {source.savedPlaylists.map((playlist, index) => <li key={index}>
        <span><strong>{playlist.title}</strong><small>{playlist.fileName}</small></span>
        <button type="button" className="secondary-button"
          disabled={waiting?.url === playlist.url && waiting.until > now}
          onClick={() => void restore(playlist)}>恢复选集（{playlist.entries.length} 项）</button>
      </li>)}
    </ul>}
    {source.links.length > 0 && <>
      <div className="task-file-toolbar">
        <input type="search" value={search} autoFocus onChange={event => setSearch(event.currentTarget.value)}
          placeholder="搜索标题、链接或文件名" aria-label="搜索来源链接" />
        <button type="button" className="secondary-button" disabled={!canSelect || !candidates.length} onClick={() =>
          setChecked(previous => new Set([...previous, ...candidates.slice(0, remaining - selected.length).map(link => link.url)]))}>
          {canSelect && candidates.length > remaining - selected.length ? `勾选前 ${remaining - selected.length} 条` : '勾选当前结果'}
        </button>
        <button type="button" className="media-link-button" disabled={!checked.size}
          onClick={() => setChecked(new Set())}>清空勾选</button>
      </div>
      <ul className="task-file-list" aria-label="恢复的来源链接">
        {matching.map(link => {
          const alreadyAdded = existing.has(link.url)
          const isChecked = checked.has(link.url) && !alreadyAdded
          return <li key={link.url}><label>
            <input type="checkbox" checked={isChecked} disabled={alreadyAdded || (!isChecked && !canSelect)}
              aria-label={link.title || link.url} onChange={() => toggle(link.url)} />
            <span>
              <strong>{link.title || new URL(link.url).hostname}{link.collection && ' · 合集'}</strong>
              <small className="source-info-url" title={link.url}>{link.url}</small>
              <small>{link.fileName}{link.position && ` · 第 ${link.position} 项`}{alreadyAdded && ' · 已在批量列表'}</small>
            </span>
          </label></li>
        })}
        {!matching.length && <li className="detail-text">没有符合搜索条件的链接。</li>}
      </ul>
      {source.links.some(link => link.collection) && <p className="field-hint">勾选合集链接可重新加载其中的条目。</p>}
      {selected.length > remaining && <p className="dialog-error" role="alert">请减少勾选，当前批次还可加入 {remaining} 条链接。</p>}
    </>}
    {source.warnings.length > 0 && <details className="source-info-warnings" open={source.links.length === 0 || undefined}>
      <summary>{source.warnings.length} 个文件需要检查</summary>
      <ul>{source.warnings.map((warning, index) => <li key={index}>
        <strong>{warning.fileName}</strong> · {warning.message}
      </li>)}</ul>
    </details>}
    {!source.links.length && !source.warnings.length && <p className="field-hint">没有找到可解析的来源链接。</p>}
    <div className="source-info-actions">
      <span role="status">已选 {selected.length} / {remaining} 条</span>
      <button type="button" className="secondary-button" onClick={onClose}>关闭核对</button>
      <button type="button" className="primary-button" disabled={!selected.length || selected.length > remaining}
        onClick={() => onAdd({
          fileName: `${source.fileCount} 个来源信息文件`, urls: selected.map(link => link.url), duplicates: source.duplicates,
          ignored: source.ignored, invalid: source.warnings.length, limit: source.limit,
        })}>加入批量列表</button>
    </div>
  </fieldset>
}
