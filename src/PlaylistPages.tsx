import { useState } from 'react'
import type { FormEvent } from 'react'
import { message, type PlaylistPageInfo } from './api'
import { maximumPlaylistIndex, maximumPlaylistLoad, playlistPageSize, type PlaylistLoading } from './link-analysis'
import { RetryTime, useRetryClock } from './RetryTime'
import { Icon } from './ui'
import './playlist-pages.css'

export type PlaylistRangeSelection = 'keep' | 'replace'

type Props = {
  playlists: PlaylistPageInfo[]
  loading: PlaylistLoading | null
  disabled: boolean
  onLoad: (playlist: PlaylistPageInfo, start: number, end: number, selection?: PlaylistRangeSelection) => void
  onStop: () => void
  onSubscribe: (playlist: PlaylistPageInfo) => void
  onExport: (playlist: PlaylistPageInfo) => void
  onLoadSelection: (playlist: PlaylistPageInfo, expression: string, chooseOnly: boolean) => Promise<void>
}

export function PlaylistPages({ playlists, loading, disabled, onLoad, onStop, onSubscribe, onExport, onLoadSelection }: Props) {
  if (!playlists.length) return null
  return <section className="playlist-pages" aria-label="播放列表范围">
    {playlists.map(playlist => (
      <PlaylistRow key={playlist.sourceUrl} playlist={playlist}
        loading={loading?.url === playlist.sourceUrl ? loading : undefined} disabled={loading !== null || disabled}
        onLoad={(start, end, selection) => onLoad(playlist, start, end, selection)}
        onStop={onStop} onSubscribe={() => onSubscribe(playlist)}
        onExport={() => onExport(playlist)}
        onLoadSelection={(expression, chooseOnly) => onLoadSelection(playlist, expression, chooseOnly)} />
    ))}
  </section>
}

function PlaylistRow({ playlist, loading, disabled, onLoad, onStop, onSubscribe, onExport, onLoadSelection }: {
  playlist: PlaylistPageInfo
  loading?: PlaylistLoading
  disabled: boolean
  onLoad: (start: number, end: number, selection?: PlaylistRangeSelection) => void
  onStop: () => void
  onSubscribe: () => void
  onExport: () => void
  onLoadSelection: (expression: string, chooseOnly: boolean) => Promise<void>
}) {
  const [first, setFirst] = useState('1')
  const [count, setCount] = useState(() => String(Math.min(20, playlist.total ?? 20)))
  const [error, setError] = useState('')
  const [expression, setExpression] = useState('')
  const [expressionError, setExpressionError] = useState('')
  const [chooseOnly, setChooseOnly] = useState(false)
  const next = playlist.nextStart
  const lastIndex = Math.min(playlist.total ?? maximumPlaylistIndex, maximumPlaylistIndex)
  const nextEnd = next === null ? null : Math.min(next + playlistPageSize - 1, lastIndex)
  const continuousEnd = next === null ? null : Math.min(next + maximumPlaylistLoad - 1, lastIndex)
  const activeRange = loading?.range
  const now = useRetryClock([playlist.rateLimitedUntil])
  const retryAt = playlist.rateLimitedUntil
  const cooling = retryAt !== undefined && retryAt > now
  const loadDisabled = disabled || cooling
  const start = Number(first)
  const quantity = Number(count)
  const validRange = /^\d+$/.test(first.trim()) && /^\d+$/.test(count.trim()) &&
    start >= 1 && start <= lastIndex && quantity >= 1 && quantity <= maximumPlaylistLoad
  const end = Math.min(start + quantity - 1, lastIndex)

  function loadRange(selection: PlaylistRangeSelection) {
    if (loadDisabled) return
    if (!validRange) {
      setError(`请输入列表内的起始编号和 1 至 ${maximumPlaylistLoad} 项的选择数量。`)
      return
    }
    setError('')
    onLoad(start, end, selection)
  }

  async function submitExpression(event: FormEvent) {
    event.preventDefault()
    const value = expression.trim()
    if (!value) {
      setExpressionError('请输入编号表达式。')
      return
    }
    setExpressionError('')
    try {
      await onLoadSelection(value, chooseOnly)
      setChooseOnly(false)
    } catch (failure) {
      setExpressionError(message(failure))
    }
  }

  const position = playlist.end >= 1 ? '已从开头检查至第 ' + playlist.end + ' 项' : ''
  const total = playlist.total == null ? '' : '共 ' + playlist.total + ' 项'

  return <article className="playlist-row">
    <div className="playlist-row-top">
      <div className="playlist-description">
        <h3 title={playlist.title}>{playlist.title}</h3>
        {(position || total) && <p>{[position, total].filter(Boolean).join(' · ')}</p>}
      </div>
      <div className="playlist-actions">
        {next !== null && nextEnd !== null && next <= nextEnd && <button className="secondary-button" type="button"
          disabled={loadDisabled} onClick={() => onLoad(next, nextEnd)}>
          <Icon name={loading ? 'clock' : 'arrow'} tiny />{loading && !activeRange ? '加载中…' : '加载第 ' + next + ' 至 ' + nextEnd + ' 项'}
        </button>}
        {next !== null && nextEnd !== null && continuousEnd !== null && continuousEnd > nextEnd && !activeRange &&
          <button className="secondary-button" type="button" disabled={loadDisabled} onClick={() => onLoad(next, continuousEnd)}>
            {playlist.total === continuousEnd ? '加载全部剩余项' : '连续加载（最多 1000 项）'}
          </button>}
        <button className="media-link-button" type="button" disabled={disabled} onClick={onSubscribe}>
          <Icon name="plus" tiny />订阅更新
        </button>
        {Boolean(playlist.members?.length) && <button className="media-link-button" type="button"
          disabled={disabled} onClick={onExport} aria-haspopup="dialog"><Icon name="tray" tiny />导出作品清单</button>}
      </div>
    </div>
    {cooling && <p className="playlist-retry-time" role="status"><RetryTime until={retryAt} /></p>}
    {activeRange && <div className="playlist-load-status">
      <p role="status">{activeRange.stopping ? '当前段结束后停止。' : '正在分段加载第 ' + activeRange.start + ' 至 ' + activeRange.end + ' 项。'}
        {activeRange.checked >= activeRange.start && ' 已检查至第 ' + activeRange.checked + ' 项。'}</p>
      <button className="secondary-button" type="button" disabled={activeRange.stopping} onClick={onStop}>停止加载</button>
    </div>}
    {playlist.total !== 0 && <details className="playlist-range">
      <summary>按范围选集</summary>
      <form onSubmit={event => { event.preventDefault(); loadRange('replace') }} noValidate>
        <div className="playlist-range-fields">
          <label>起始编号<input value={first} inputMode="numeric" maxLength={10}
            disabled={loadDisabled} onChange={event => { setFirst(event.target.value); setError('') }} /></label>
          <label>选择数量<input value={count} inputMode="numeric" maxLength={4}
            disabled={loadDisabled} onChange={event => { setCount(event.target.value); setError('') }} /></label>
          {validRange && <output className="playlist-range-count" aria-live="polite">
            {start === end ? `第 ${start} 项` : `第 ${start} 至 ${end} 项`} · {end - start + 1} 个编号
          </output>}
        </div>
        <div className="playlist-actions playlist-range-actions">
          <button className="primary-button" type="submit" disabled={loadDisabled}>加载并只选这段</button>
          <button className="secondary-button" type="button" disabled={loadDisabled} onClick={() => loadRange('keep')}>仅加载</button>
        </div>
      </form>
      <p className="playlist-expression-hint">只选这段会用本段返回的作品替换当前勾选。</p>
      {error && <p className="dialog-error" role="alert">{error}</p>}
    </details>}
    {playlist.total !== 0 && <details className="playlist-range">
      <summary>按表达式加载</summary>
      <form className="playlist-range-fields playlist-expression-fields" onSubmit={event => void submitExpression(event)} noValidate>
        <label>编号表达式<input value={expression} placeholder="1,5:9,11:19:2" maxLength={3400}
          disabled={loadDisabled} spellCheck={false} autoComplete="off" autoCapitalize="off"
          aria-invalid={Boolean(expressionError)}
          onChange={event => { setExpression(event.currentTarget.value); setExpressionError('') }} /></label>
        <button className="secondary-button" type="submit" disabled={loadDisabled}>{loading ? '加载中…' : '加载编号'}</button>
      </form>
      <label className="checkline playlist-expression-choice">
        <input type="checkbox" checked={chooseOnly} disabled={disabled}
          onChange={event => setChooseOnly(event.target.checked)} />
        只勾选本次加载的条目
      </label>
      <p className="playlist-expression-hint">区间包含起止编号，每次最多 100 项。
        {playlist.total == null ? '确认总数后可使用负数或倒序。' : ' -1 表示末项，9:1:-2 每隔一项倒序加载。'}
      </p>
      {expressionError && <p className="dialog-error" role="alert">{expressionError}</p>}
    </details>}
  </article>
}
