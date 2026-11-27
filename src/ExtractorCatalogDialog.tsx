import { useEffect, useRef, useState } from 'react'
import type { FormEvent } from 'react'
import { api, message, safeWebUrl } from './api'
import type { EngineExtractor, EngineExtractorCatalog, EngineExtractorMatch } from './api'
import { Icon, Modal } from './ui'
import './extractor-catalog.css'

const pageSize = 30
const filters = {
  all: '全部提取器',
  list: '频道与列表',
  search: '搜索',
  live: '直播',
  broken: '上游标记失效',
} as const
type Filter = keyof typeof filters
type Mode = 'catalog' | 'link'

const aliases = [
  ['bilibili', '哔哩哔哩 B站 B 站 b23.tv'],
  ['youtube', '油管 youtu.be'],
  ['douyin', '抖音 douyin.com'],
  ['tiktok', '国际版抖音 tiktok.com'],
  ['acfun', 'A站 A 站 acfun.cn'],
  ['weibo', '微博 weibo.com'],
  ['xiaohongshu', '小红书 xiaohongshu.com'],
  ['ximalaya', '喜马拉雅 ximalaya.com'],
  ['twitter', 'X 推特 x.com'],
] as const
const weChatSearch = '微信视频号 weixin.qq.com channels.weixin.qq.com wechat sph 播放链接'

export default function ExtractorCatalogDialog({ initialUrl, onClose, onAnalyze }: {
  initialUrl?: string
  onClose: () => void
  onAnalyze: (url: string) => void
}) {
  const [mode, setMode] = useState<Mode>(initialUrl ? 'link' : 'catalog')
  const [catalog, setCatalog] = useState<EngineExtractorCatalog>()
  const [catalogError, setCatalogError] = useState('')
  const [catalogAttempts, setCatalogAttempts] = useState(0)
  const [query, setQuery] = useState('')
  const [filter, setFilter] = useState<Filter>('all')
  const [page, setPage] = useState(0)
  const [url, setUrl] = useState(initialUrl ?? '')
  const [matching, setMatching] = useState(false)
  const [matchError, setMatchError] = useState('')
  const [match, setMatch] = useState<{ url: string; result: EngineExtractorMatch }>()
  const activeRequest = useRef<object | null>(null)

  useEffect(() => {
    if (mode !== 'catalog' || catalog) return
    let active = true
    api.engineExtractorCatalog().then(result => { if (active) setCatalog(result) })
      .catch(failure => { if (active) setCatalogError(message(failure)) })
    return () => { active = false }
  }, [mode, catalog, catalogAttempts])
  useEffect(() => () => { activeRequest.current = null }, [])

  function changeUrl(value: string) {
    activeRequest.current = null
    setMatching(false)
    setMatch(undefined)
    setMatchError('')
    setUrl(value)
  }

  async function matchUrl(event: FormEvent) {
    event.preventDefault()
    if (activeRequest.current) return
    const normalized = safeWebUrl(url.trim())
    if (!normalized) {
      setMatchError('请填写有效的 HTTP 或 HTTPS 链接。')
      return
    }
    const request = {}
    activeRequest.current = request
    setMatch(undefined)
    setMatchError('')
    setMatching(true)
    try {
      const result = await api.matchEngineExtractor(normalized)
      if (activeRequest.current === request) setMatch({ url: normalized, result })
    } catch (failure) {
      if (activeRequest.current === request) setMatchError(message(failure))
    } finally {
      if (activeRequest.current === request) {
        activeRequest.current = null
        setMatching(false)
      }
    }
  }

  const search = lookupText(query.trim())
  const filtered = (catalog?.entries ?? []).filter(entry => matchesFilter(entry, filter) && matchesQuery(entry, search))
  const visible = filtered.slice(page * pageSize, (page + 1) * pageSize)
  const showWeChat = filter === 'all' && weChatSearch.includes(search)

  return <Modal title="网站支持" className="extractor-catalog" onClose={onClose}>
    <div className="extractor-modes" role="group" aria-label="查询方式">
      <button className="secondary-button" type="button" aria-pressed={mode === 'catalog'} onClick={() => setMode('catalog')}>按名称查找</button>
      <button className="secondary-button" type="button" aria-pressed={mode === 'link'} onClick={() => setMode('link')}>按链接匹配</button>
    </div>
    {mode === 'catalog' ? <section aria-label="引擎提取器清单">
      <div className="extractor-catalog-controls">
        <label>站点或提取器名称
          <input type="search" value={query} data-autofocus placeholder="例如哔哩哔哩或 Spotify"
            onChange={event => { setQuery(event.currentTarget.value); setPage(0) }} />
        </label>
        <label>筛选
          <select value={filter} onChange={event => { setFilter(event.currentTarget.value as Filter); setPage(0) }}>
            {Object.entries(filters).map(([key, label]) => <option key={key} value={key}>{label}</option>)}
          </select>
        </label>
      </div>
      {catalog && <p className="extractor-result-meta" role="status">yt-dlp {catalog.version ?? '当前版本'} · {filtered.length} / {catalog.entries.length} 个提取器</p>}
      {showWeChat && <div className="extractor-local"><strong>微信视频号</strong><span>支持网页播放链接和可读取的 MP4 直链，分享短链可自动连接本机解析服务</span></div>}
      {!catalog && !catalogError && <p className="extractor-result-meta" role="status">正在读取当前引擎的提取器…</p>}
      {!catalog && catalogError && <div className="extractor-catalog-retry">
        <p role="alert" className="dialog-error">{catalogError}</p>
        <button className="secondary-button" type="button" onClick={() => { setCatalogError(''); setCatalogAttempts(attempt => attempt + 1) }}>重新读取</button>
      </div>}
      {catalog && !visible.length && <p className="empty-list">没有匹配的引擎提取器。</p>}
      {!!visible.length && <ul className="extractor-list" aria-label="提取器" key={`${page}/${filter}/${search}`}>
        {visible.map(entry => <ExtractorRow key={entry.name} entry={entry} />)}
      </ul>}
      {filtered.length > pageSize && <nav className="extractor-pages" aria-label="提取器分页">
        <span role="status">第 {page * pageSize + 1}–{page * pageSize + visible.length} 条</span>
        <button className="secondary-button" type="button" disabled={page === 0} onClick={() => setPage(page - 1)}>上一页</button>
        <button className="secondary-button" type="button" disabled={(page + 1) * pageSize >= filtered.length} onClick={() => setPage(page + 1)}>下一页</button>
      </nav>}
      <p className="extractor-note">频道、搜索和直播按提取器名称归类。具体链接可用「按链接匹配」核对。</p>
    </section> : <form className="extractor-link-form" aria-busy={matching} onSubmit={event => void matchUrl(event)}>
      <label>媒体链接
        <input type="text" inputMode="url" data-autofocus value={url}
          placeholder="粘贴一条 HTTP 或 HTTPS 链接" spellCheck={false} maxLength={8192}
          onChange={event => changeUrl(event.currentTarget.value)} />
      </label>
      <div className="extractor-link-actions">
        <button className="primary-button" type="submit" disabled={!url.trim() || matching}><Icon name="search" />{matching ? '正在匹配…' : '匹配网址规则'}</button>
        {match && <button className="secondary-button" type="button" onClick={() => onAnalyze(match.url)}>解析此链接</button>}
      </div>
      <p className="extractor-note">匹配时只读取本机引擎规则。点「解析此链接」后会连接站点获取媒体。</p>
      {matchError && <p className="dialog-error" role="alert">{matchError}</p>}
      {match && <div className="extractor-match" aria-live="polite">
        {match.result.localSupport && <div className="extractor-local"><strong>{match.result.localSupport}</strong></div>}
        {match.result.entries.length ? <ul className="extractor-list" aria-label="匹配结果">
          {match.result.entries.map(entry => <ExtractorRow key={entry.name} entry={entry} />)}
        </ul> : <p className="empty-list">当前引擎没有返回匹配规则。</p>}
      </div>}
    </form>}
  </Modal>
}

function ExtractorRow({ entry }: { entry: EngineExtractor }) {
  const tags = [entry.broken && filters.broken, capability(entry.name)].filter(Boolean)
  return <li>
    <div className="extractor-row-title"><code>{entry.name}</code>{tags.map(tag => <span key={tag || ''}>{tag}</span>)}</div>
    {entry.description && <p>{entry.description}</p>}
  </li>
}

function lookupText(text: string) {
  return text.normalize('NFKC').toLocaleLowerCase()
}

function matchesQuery(entry: EngineExtractor, query: string) {
  const name = lookupText(entry.name)
  const related = aliases.find(([prefix]) => name.startsWith(prefix))?.[1] ?? ''
  return lookupText(`${name} ${entry.description ?? ''} ${related}`).includes(query)
}

function matchesFilter(entry: EngineExtractor, filter: Filter) {
  if (filter === 'all') return true
  if (filter === 'broken') return entry.broken
  return capability(entry.name) === filters[filter]
}

function capability(name: string) {
  const value = lookupText(name)
  if (value === 'generic' || value.startsWith('generic:')) return '通用解析候选'
  if (/(?:search(?:_url|date)?|:search:date)$/.test(value)) return filters.search
  if (/(?:live|livestream|:linear)$/.test(value)) return filters.live
  if (/(?:playlist|collection(?:list)?|serieslist|channel|:user|:album|:set|:tab|spacevideo|spaceaudio)$/.test(value)) return filters.list
  return undefined
}
