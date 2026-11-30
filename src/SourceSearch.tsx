import { useEffect, useRef, useState } from 'react'
import type { FormEvent } from 'react'
import { api, message } from './api'
import type { MediaItem, SearchProvider, SearchResult, SearchSourceReport } from './api'
import { accountLists, isBilibiliFavoriteList } from './account-lists'
import { linksInText } from './link-analysis'
import { displaySchedule } from './SchedulePicker'
import { Icon, Modal } from './ui'
import './source-search.css'

const sources = [
  ['all', '全部平台'],
  ['youtube', 'YouTube'],
  ['bilibili', '哔哩哔哩'],
  ['soundcloud', 'SoundCloud'],
] as const

type Source = SearchProvider | 'all'

type Props = {
  onResults: (items: MediaItem[], warnings: string[]) => void
  onAccountList: (url: string) => void
  onClose: () => void
}

export function SourceSearch({ onResults, onAccountList, onClose }: Props) {
  const [showLists, setShowLists] = useState(false)
  const [favoriteLink, setFavoriteLink] = useState('')
  const [favoriteError, setFavoriteError] = useState('')
  const [source, setSource] = useState<Source>('youtube')
  const [query, setQuery] = useState('')
  const [singleLimit, setSingleLimit] = useState(20)
  const [perSourceLimit, setPerSourceLimit] = useState(20)
  const [searching, setSearching] = useState(false)
  const [error, setError] = useState('')
  const [empty, setEmpty] = useState(false)
  const [warnings, setWarnings] = useState<string[]>([])
  const [combined, setCombined] = useState<SearchResult | null>(null)
  const [now, setNow] = useState(() => Date.now())
  const activeRequest = useRef<object | null>(null)
  const allSources = source === 'all'
  const combinedCount = combined?.items.length ?? 0
  const retryAt = allSources || combinedCount ? undefined : combined?.sources?.[0]?.rateLimitedUntil
  const waiting = retryAt !== undefined && retryAt * 1000 > now

  useEffect(() => () => { activeRequest.current = null }, [])
  useEffect(() => {
    if (retryAt === undefined || !waiting) return
    const timer = window.setTimeout(() => setNow(Date.now()), Math.max(0, retryAt * 1000 - Date.now()) + 10)
    return () => window.clearTimeout(timer)
  }, [now, retryAt, waiting])

  function resetFeedback() {
    setError('')
    setEmpty(false)
    setWarnings([])
    setCombined(null)
  }

  function close() {
    activeRequest.current = null
    onClose()
  }

  function openFavoriteList(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    const links = linksInText(favoriteLink)
    if (links.length !== 1 || !isBilibiliFavoriteList(new URL(links[0]))) {
      setFavoriteError('请在哔哩哔哩打开一个具体的收藏夹，再复制该收藏夹的链接。')
      return
    }
    onAccountList(links[0])
  }

  async function search(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (activeRequest.current || !query.trim() || waiting) return
    if (combined?.items.length) {
      onResults(combined.items, combined.warnings)
      close()
      return
    }

    const request = {}
    activeRequest.current = request
    setSearching(true)
    resetFeedback()
    try {
      const result = await api.search(source, query.trim(), allSources ? perSourceLimit : singleLimit)
      if (activeRequest.current !== request) return
      if (result.sources?.length) {
        setNow(Date.now())
        setCombined(result)
        return
      }
      if (result.items.length) {
        onResults(result.items, result.warnings)
        close()
        return
      }
      setEmpty(true)
      setWarnings(result.warnings)
    } catch (failure) {
      if (activeRequest.current === request) setError(message(failure))
    } finally {
      if (activeRequest.current === request) {
        activeRequest.current = null
        setSearching(false)
      }
    }
  }

  return <Modal title="站内搜索" onClose={close}>
    <div className="source-search-modes" role="group" aria-label="查找方式">
      <button className="secondary-button" type="button" aria-pressed={!showLists} disabled={searching}
        onClick={() => setShowLists(false)}>关键词搜索</button>
      <button className="secondary-button" type="button" aria-pressed={showLists} disabled={searching}
        onClick={() => setShowLists(true)}>账号列表</button>
    </div>
    {showLists ? <section className="source-account-lists" aria-label="账号列表">
      <p className="field-hint">使用对应网站的登录设置读取列表。打开后勾选要下载的作品。</p>
      {accountLists.map(({ id, site, lists }) => <fieldset key={id}>
        <legend>{site}</legend>
        {lists.map(({ label, url }) => <button key={url} className="secondary-button" type="button" onClick={() => onAccountList(url)}>
          {label}<Icon name="arrow" tiny />
        </button>)}
        {id === 'bilibili' && <details className="source-favorite-list">
          <summary>打开收藏夹链接</summary>
          <form className="source-search-form" onSubmit={openFavoriteList}>
            <label>收藏夹链接
              <input value={favoriteLink} placeholder="粘贴具体收藏夹的链接" autoComplete="off" spellCheck={false}
                onChange={event => { setFavoriteLink(event.currentTarget.value); setFavoriteError('') }} />
            </label>
            {favoriteError && <p className="dialog-error" role="alert">{favoriteError}</p>}
            <button className="primary-button" type="submit" disabled={!favoriteLink.trim()}>查看收藏夹<Icon name="arrow" tiny /></button>
          </form>
        </details>}
      </fieldset>)}
    </section> : <form className="source-search-form" aria-busy={searching} onSubmit={event => void search(event)}>
      <div className="source-search-controls">
        <label>平台
          <select value={source} onChange={event => { setSource(event.currentTarget.value as Source); resetFeedback() }} disabled={searching}>
            {sources.map(([id, title]) => <option key={id} value={id}>{title}</option>)}
          </select>
        </label>
        <label>{allSources ? '每个平台最多' : '最多返回'}
          <select value={allSources ? perSourceLimit : singleLimit} onChange={event => {
            const limit = Number(event.currentTarget.value)
            if (allSources) setPerSourceLimit(limit)
            else setSingleLimit(limit)
            resetFeedback()
          }} disabled={searching}>
            {(allSources ? [10, 20, 30] : [10, 20, 50]).map(count => <option key={count} value={count}>{count} 条</option>)}
          </select>
        </label>
      </div>
      <label>搜索关键词
        <input type="search" value={query} placeholder="输入标题、作者或关键词" data-autofocus
          required maxLength={240} disabled={searching}
          onChange={event => { setQuery(event.currentTarget.value); resetFeedback() }} />
      </label>
      {searching && <p className="source-search-feedback" role="status">正在搜索…</p>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
      {empty && <p className="source-search-feedback" role="status">
        {warnings.length ? '没有取得可供选择的结果。' : '没有找到结果，换个关键词试试。'}
      </p>}
      {warnings.length > 0 && <ul className="source-search-warnings" aria-label="搜索详情">
        {warnings.map((warning, index) => <li key={index}>{warning}</li>)}
      </ul>}
      {combined?.sources && <ul className="source-search-reports" aria-label="各平台搜索结果" aria-live="polite">
        {combined.sources.map(report => <SourceReport key={report.id} report={report} />)}
      </ul>}
      <div className="dialog-actions">
        <button className="secondary-button" type="button" onClick={close}>{combined ? '关闭' : '取消'}</button>
        <button className="primary-button" type="submit" disabled={searching || !query.trim() || waiting}>
          <Icon name={combinedCount ? 'arrow' : 'search'} />
          {combinedCount ? `查看 ${combinedCount} 条结果` : searching ? '搜索中…' : '搜索'}
        </button>
      </div>
    </form>}
  </Modal>
}

function SourceReport({ report }: { report: SearchSourceReport }) {
  const until = report.rateLimitedUntil
  const outcome = until && !report.count ? '站点限流' : report.error ? '搜索失败' : report.count ? `${report.count} 条可选` :
    report.duplicates ? '结果已合并' : '未找到结果'
  return <li>
    <div className="source-search-report-heading"><strong>{report.label}</strong>
      <span className={report.error ? 'source-search-report-error' : undefined}>{outcome}</span>
    </div>
    {report.error && <p>{report.error}</p>}
    {until !== undefined && <p>最早可重试时间 <time dateTime={new Date(until * 1000).toISOString()}>{displaySchedule(until)}</time></p>}
    {report.duplicates > 0 && <p>合并了 {report.duplicates} 条重复结果</p>}
    {report.warnings.map((warning, index) => <p key={index}>{warning}</p>)}
  </li>
}
