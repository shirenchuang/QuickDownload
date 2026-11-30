import { useEffect, useId, useState } from 'react'
import type { FormEvent } from 'react'
import type { LibraryMatch, LibraryMediaKind, MediaDetailsReport, MediaItem } from './api'
import { api, mediaIdentity, message } from './api'
import { emptyMediaFilters, mediaFilterMatch, mediaKeywordMatcher, sourcePosition, sourceResolution } from './batch-metadata'
import type { MediaFilters } from './batch-metadata'
import { compareMedia, knownDuration, mediaSorts } from './batch-order'
import type { MediaSort } from './batch-order'
import { LiveBadge } from './MediaDetails'
import { mediaCountLabels, metadataCounts, metadataMatcher, metadataRuleError, MetadataAccessField, MetadataCountFields, MetadataLicenseField, sourceAvailabilityLabel, SourceResolutionField, VideoOrientationField } from './MediaMetadataFields'
import type { MediaMetadataRules } from './MediaMetadataFields'
import { RetryTime, useRetryClock } from './RetryTime'
import { formatDuration, Icon, SourceImage } from './ui'
import { orientationLabels, videoOrientation } from './video-orientation'
import './batch-selection.css'

type Ranges = MediaMetadataRules & { minDuration: string; maxDuration: string; after: string; before: string }
const emptyRanges: Ranges = { minDuration: '', maxDuration: '', after: '', before: '' }
const hasRangeValues = (range: Ranges) => Object.values(range).some(value => value != null && value !== '')
const sortFields: Partial<Record<MediaSort, 'viewCount' | 'likeCount' | 'commentCount'>> = {
  mostViewed: 'viewCount', leastViewed: 'viewCount', mostLiked: 'likeCount', leastLiked: 'likeCount',
  mostCommented: 'commentCount', leastCommented: 'commentCount',
}
const recordLookupSize = 1000
type LibraryLookup = {
  items: MediaItem[]
  kind: LibraryMediaKind
  request: number
  matches?: Map<string, LibraryMatch>
  error?: string
}

function rangeError(ranges: Ranges) {
  const { minDuration, maxDuration, after, before } = ranges
  if ([minDuration, maxDuration].some(value => value && (!Number.isSafeInteger(Number(value)) || Number(value) < 0))) return '时长须为非负整数（秒）。'
  if (minDuration && maxDuration && Number(minDuration) > Number(maxDuration)) return '时长下限须小于或等于上限。'
  if ([after, before].some(value => value && !/^\d{4}-\d{2}-\d{2}$/.test(value))) return '日期年份须在 1 到 9999 之间。'
  if (after && before && after > before) return '开始日期须早于或等于结束日期。'
  return metadataRuleError(ranges)
}

function rangeMatch(item: MediaItem, { minDuration, maxDuration, after, before }: Ranges) {
  const duration = knownDuration(item)
  if (duration !== null && ((minDuration && duration < Number(minDuration)) || (maxDuration && duration > Number(maxDuration)))) return 'outside'
  const date = item.publishedOn
  if (date && ((after && date < after) || (before && date > before))) return 'outside'
  return (duration === null && (minDuration || maxDuration)) || (!date && (after || before)) ? 'unknown' : 'match'
}

export function BatchSelection({ items, unchecked, sort, mediaFilters, downloadResolutionFloor,
  libraryKind, onOpenLibraryTask, onSort, onChange, onMediaFiltersChange, onUseResolutionFloor, onDetails }: {
  items: MediaItem[]
  unchecked: ReadonlySet<string>
  sort: MediaSort
  mediaFilters: MediaFilters
  downloadResolutionFloor?: number
  libraryKind?: LibraryMediaKind
  onOpenLibraryTask?: (id: string) => void
  onSort: (sort: MediaSort) => void
  onChange: (unchecked: ReadonlySet<string>) => void
  onMediaFiltersChange: (filters: MediaFilters) => void
  onUseResolutionFloor?: (floor: number) => void
  onDetails: (items: MediaItem[]) => Promise<MediaDetailsReport>
}) {
  const [platform, setPlatform] = useState('')
  const [selection, setSelection] = useState('all')
  const [keyword, setKeyword] = useState('')
  const [ranges, setRanges] = useState(emptyRanges)
  const [draft, setDraft] = useState(emptyRanges)
  const [includeUnknown, setIncludeUnknown] = useState(false)
  const resolutionHint = useId()
  const [lookingUp, setLookingUp] = useState(false)
  const [lookedUp, setLookedUp] = useState<ReadonlySet<string>>(() => new Set())
  const [detailMessage, setDetailMessage] = useState('')
  const [detailWarnings, setDetailWarnings] = useState<string[]>([])
  const [rateLimits, setRateLimits] = useState<ReadonlyMap<string, number>>(() => new Map())
  const [libraryRequest, setLibraryRequest] = useState(0)
  const [library, setLibrary] = useState<LibraryLookup>()
  const [recordFilter, setRecordFilter] = useState('all')
  const libraryResult = library?.items === items && library.kind === libraryKind && library.request === libraryRequest ? library : undefined
  const records = libraryResult?.matches
  const checkingRecords = Boolean(libraryKind && libraryRequest && !libraryResult)
  const mediaLabel = libraryKind === 'audio' ? '音频' : '视频'
  const recordLabels = { saved: '已有' + mediaLabel, queued: '已在队列', archived: '有归档记录' }
  useEffect(() => {
    if (!libraryKind || !libraryRequest) return
    let current = true
    const result = { items, kind: libraryKind, request: libraryRequest }
    async function check() {
      const matches = new Map<string, LibraryMatch>()
      for (let first = 0; first < items.length && current; first += recordLookupSize) {
        const rows = await api.checkLibraryMatches(items.slice(first, first + recordLookupSize), result.kind)
        rows.forEach(row => matches.set(row.key, row))
      }
      if (current) setLibrary({ ...result, matches })
    }
    void check().catch(error => { if (current) setLibrary({ ...result, error: message(error) }) })
    return () => { current = false }
  }, [items, libraryKind, libraryRequest])
  const now = useRetryClock(rateLimits.values())
  const platforms = [...new Set(items.map(item => item.source))]
  const matchKeyword = mediaKeywordMatcher(keyword)
  const hasMediaFilters = Object.values(mediaFilters).some(Boolean)
  const hasRanges = hasRangeValues(ranges)
  const sortField = sortFields[sort]
  const matchMetadata = metadataMatcher(ranges)
  const missingDetails: MediaItem[] = []
  let unknownCount = 0
  let unknownLicenseCount = 0
  let checkedCount = 0
  const visible = items.flatMap(item => {
    const key = mediaIdentity(item)
    const checked = !unchecked.has(key)
    if (checked) checkedCount += 1
    const record = records?.get(key)
    if ((platform && item.source !== platform) ||
      (selection === 'selected' && !checked) || (selection === 'unselected' && checked) ||
      (records && ((recordFilter === 'new' && record) || (recordFilter === 'known' && !record)))) return []
    if (matchKeyword && !matchKeyword(item)) return []
    const range = rangeMatch(item, ranges)
    const media = mediaFilterMatch(item, mediaFilters)
    const metadata = matchMetadata(item)
    if (range === 'outside' || media === 'outside' || metadata === 'outside') return []
    const unknown = range === 'unknown' || media === 'unknown' || metadata === 'unknown'
    if (item.isFlat && (unknown || metadata === 'unknownLicense' || (sortField && item[sortField] == null) ||
      (!hasRanges && !hasMediaFilters && !sortField))) missingDetails.push(item)
    if (metadata === 'unknownLicense') { unknownLicenseCount += 1; return [] }
    if (unknown) {
      unknownCount += 1
      if (!includeUnknown) return []
    }
    return [{ item, key, checked, record, position: sourcePosition(item) }]
  })
  if (sort !== 'original') visible.sort((a, b) => compareMedia(a.item, b.item, sort))
  const visibleChecked = visible.filter(row => row.checked).length
  const visibleNew = visible.filter(row => !row.record)
  const hiddenChecked = checkedCount - visibleChecked
  const allVisibleChecked = visible.length > 0 && visibleChecked === visible.length
  const waiting = missingDetails.map(item => rateLimits.get(mediaIdentity(item)) ?? 0).filter(until => until > now)
  const available = new Map(missingDetails.flatMap(item => {
    const key = mediaIdentity(item)
    return (rateLimits.get(key) ?? 0) <= now ? [[key, item] as const] : []
  }))
  const untried = [...available].flatMap(([key, item]) => lookedUp.has(key) ? [] : [item])
  const lookup = (untried.length ? untried : [...lookedUp].flatMap(key => {
    const item = available.get(key)
    return item ? [item] : []
  })).slice(0, 20)
  const error = rangeError(draft)

  function selectOnly(keys: Set<string>) {
    const next = new Set(unchecked)
    for (const item of items) {
      const key = mediaIdentity(item)
      if (keys.has(key)) next.delete(key)
      else next.add(key)
    }
    onChange(next)
  }

  function applyRanges(event: FormEvent) {
    event.preventDefault()
    if (!error) setRanges(draft)
  }

  async function loadDetails() {
    if (lookingUp || !lookup.length) return
    const keys = lookup.map(mediaIdentity)
    setLookingUp(true)
    setDetailMessage('')
    setDetailWarnings([])
    try {
      const report = await onDetails(lookup)
      setRateLimits(previous => {
        const next = new Map(previous)
        keys.forEach(key => next.delete(key))
        report.rateLimited?.forEach(({ key, until }) => next.set(key, until))
        return next
      })
      setDetailMessage(`已补查 ${report.items.length} 项${report.warnings.length ? ` · ${report.warnings.length} 项未取得详情` : ''}`)
      setDetailWarnings(report.warnings)
    } catch (failure) {
      setDetailWarnings([message(failure)])
    } finally {
      // Keep earlier attempts ahead of this batch, even when the request failed.
      setLookedUp(previous => {
        const next = new Set(previous)
        for (const key of keys) {
          next.delete(key)
          next.add(key)
        }
        return next
      })
      setLookingUp(false)
    }
  }

  return <section className="batch-preview" aria-label="条目选择">
    <div className="section-title">
      <h3 className="preview-title">选择条目 <small>{checkedCount} / {items.length}</small></h3>
      <button className="secondary-button" type="button" disabled={!visible.length} onClick={() => {
        const next = new Set(unchecked)
        for (const { key } of visible) {
          if (allVisibleChecked) next.add(key)
          else next.delete(key)
        }
        onChange(next)
      }}>{allVisibleChecked ? '取消勾选当前列表' : '勾选当前列表'}</button>
    </div>
    <input className="batch-keyword" type="search" aria-label="按标题、作者或原编号搜索" placeholder="搜索标题、作者或原编号"
      value={keyword} onChange={event => setKeyword(event.currentTarget.value)} />
    <div className="batch-toolbar">
      {platforms.length > 1 && <select aria-label="按来源筛选" value={platform} onChange={event => setPlatform(event.target.value)}>
        <option value="">全部来源</option>
        {platforms.map(source => <option key={source} value={source}>{source}</option>)}
      </select>}
      <select aria-label="按勾选状态筛选" value={selection} onChange={event => setSelection(event.target.value)}>
        <option value="all">全部条目</option><option value="selected">已勾选</option><option value="unselected">未勾选</option>
      </select>
      <select aria-label="条目排序" value={sort} onChange={event => onSort(event.target.value as MediaSort)}>
        {mediaSorts.map(([id, label]) => <option key={id} value={id}>{label}</option>)}
      </select>
    </div>
    {libraryKind && <div className="batch-library">
      <button type="button" className="secondary-button" disabled={checkingRecords}
        onClick={() => setLibraryRequest(value => value + 1)}>
        {checkingRecords ? '正在核对记录…' : records ? '刷新下载记录' : '核对下载记录'}
      </button>
      {records && <>
        <select aria-label="按下载记录筛选" value={recordFilter} onChange={event => setRecordFilter(event.currentTarget.value)}>
          <option value="all">不限下载记录</option>
          <option value="new">仅未匹配记录</option>
          <option value="known">仅有记录</option>
        </select>
        <span role="status">{records.size ? `${records.size} 项已有${mediaLabel}、队列或归档记录` : '当前作品未匹配本机下载记录'}</span>
        {records.size > 0 && visibleNew.length > 0 && <button type="button" className="secondary-button"
          onClick={() => {
            selectOnly(new Set(visibleNew.map(row => row.key)))
            setRecordFilter('new')
          }}>仅勾选当前新作品</button>}
      </>}
      {libraryResult?.error && <p role="alert" className="batch-filter-error">{libraryResult.error}</p>}
    </div>}
    <details className="batch-ranges">
      <summary>筛选时长、互动量、许可和发布日期{hasRanges && <span>已应用</span>}</summary>
      <form className="batch-range-form" onSubmit={applyRanges}>
        <label>时长下限（秒）<input type="number" min={0} step={1} value={draft.minDuration}
          onChange={event => setDraft({ ...draft, minDuration: event.currentTarget.value })} /></label>
        <label>时长上限（秒）<input type="number" min={0} step={1} value={draft.maxDuration}
          onChange={event => setDraft({ ...draft, maxDuration: event.currentTarget.value })} /></label>
        {metadataCounts.map(field => <MetadataCountFields key={field.field} field={field} rules={draft}
          onChange={changes => setDraft({ ...draft, ...changes })} />)}
        <MetadataLicenseField rules={draft} onChange={changes => setDraft({ ...draft, ...changes })} />
        <MetadataAccessField checked={draft.skipRestricted} label="隐藏来源标注为受限的作品"
          onChange={checked => setDraft({ ...draft, skipRestricted: checked || undefined })} />
        <label>发布起始日期<input type="date" value={draft.after}
          onChange={event => setDraft({ ...draft, after: event.currentTarget.value })} /></label>
        <label>发布截止日期<input type="date" value={draft.before}
          onChange={event => setDraft({ ...draft, before: event.currentTarget.value })} /></label>
        {error && <p className="batch-filter-error" role="alert">{error}</p>}
        <div className="batch-range-actions">
          <button className="secondary-button" type="submit" disabled={Boolean(error)}>应用范围</button>
          {(hasRanges || hasRangeValues(draft)) && <button className="secondary-button" type="button" onClick={() => {
            setDraft(emptyRanges)
            setRanges(emptyRanges)
            setIncludeUnknown(false)
          }}>清除范围</button>}
        </div>
      </form>
    </details>
    <details className="batch-ranges">
      <summary>筛选画面、字幕和直播{hasMediaFilters && <span>已应用</span>}</summary>
      <div className="batch-range-form batch-media-filters">
        <SourceResolutionField value={mediaFilters.quality ? Number(mediaFilters.quality) : undefined} describedBy={resolutionHint}
          onChange={floor => onMediaFiltersChange({ ...mediaFilters, quality: floor === undefined ? '' : String(floor) })} />
        <VideoOrientationField value={mediaFilters.orientation} onChange={orientation => onMediaFiltersChange({ ...mediaFilters, orientation })} />
        <label>字幕情况<select value={mediaFilters.captions} onChange={event => onMediaFiltersChange({ ...mediaFilters, captions: event.currentTarget.value })}>
          <option value="">不限</option><option value="any">有字幕</option><option value="manual">有人工字幕</option>
          <option value="automatic">有自动字幕</option><option value="none">无字幕</option>
        </select></label>
        <label>直播状态<select value={mediaFilters.live} onChange={event => onMediaFiltersChange({ ...mediaFilters, live: event.currentTarget.value })}>
          <option value="">不限</option><option value="ondemand">点播或回放</option>
          <option value="live">直播中或待开播</option><option value="recorded">直播回放</option>
        </select></label>
        <p className="field-hint batch-resolution-hint" id={resolutionHint}>按画面较短的一边筛选。1080×1920 的竖屏视频计为 1080p。</p>
        {mediaFilters.quality && Number(mediaFilters.quality) === downloadResolutionFloor ?
          <p className="field-hint" role="status">此分辨率也用于下载筛选。</p> :
          mediaFilters.quality && onUseResolutionFloor && <button className="secondary-button" type="button"
            onClick={() => onUseResolutionFloor(Number(mediaFilters.quality))}>用于下载筛选</button>}
        {hasMediaFilters && <button className="secondary-button" type="button" onClick={() => onMediaFiltersChange(emptyMediaFilters)}>清除媒体筛选</button>}
      </div>
    </details>
    {(visible.length !== items.length || hasRanges || hasMediaFilters || matchKeyword) && <div className="batch-match-count">
      <span role="status">当前结果 {visible.length} 项 · 已勾选 {visibleChecked} 项
        {hiddenChecked > 0 ? ` · 另有 ${hiddenChecked} 项已勾选` : ''}</span>
      {hiddenChecked > 0 && visible.length > 0 && <button className="secondary-button" type="button"
        onClick={() => selectOnly(new Set(visible.map(row => row.key)))}>仅勾选当前结果</button>}
    </div>}
    {unknownLicenseCount > 0 && <p className="field-hint" role="status">{unknownLicenseCount} 项未取得来源标注许可。</p>}
    {unknownCount > 0 && <label className="checkline batch-unknown-filter">
      <input type="checkbox" checked={includeUnknown} onChange={event => setIncludeUnknown(event.currentTarget.checked)} />
      <span>包含缺少筛选所需信息的 {unknownCount} 项</span>
    </label>}
    {(lookingUp || lookup.length > 0 || detailMessage || detailWarnings.length > 0 || waiting.length > 0) && <div className="batch-detail-lookup">
      {(lookingUp || lookup.length > 0) && <button className="secondary-button" type="button" disabled={lookingUp} onClick={() => void loadDetails()}>
        {lookingUp ? '正在补查…' : `${untried.length ? '补查' : '重试补查'} ${lookup.length} 项详情`}
      </button>}
      {detailMessage && <span role="status">{detailMessage}</span>}
      {waiting.length > 0 && <span className="batch-detail-wait" role="status">
        {waiting.length} 项受限 · <RetryTime until={Math.min(...waiting)} />
      </span>}
      {detailWarnings.length > 0 && <details><summary>查看补查提示</summary><ul>
        {detailWarnings.map((warning, index) => <li key={index}>{warning}</li>)}
      </ul></details>}
    </div>}
    <div className="batch-items">
      {visible.map(({ item, key, checked, record, position }) => {
        const duration = knownDuration(item)
        const orientation = hasMediaFilters ? videoOrientation(item) : undefined
        const dimensions = hasMediaFilters ? sourceResolution(item).dimensions : undefined
        const until = rateLimits.get(key)
        const action = record?.status === 'saved' ? '查看成品' : '查看任务'
        const positionLabel = position === undefined ? '' : `第 ${position} 项`
        return <div className="batch-item-row" key={key}>
          <label className="checkline batch-item">
            <input type="checkbox" aria-label={positionLabel ? `${item.title}，${positionLabel}` : item.title} checked={checked} onChange={() => {
              const next = new Set(unchecked)
              if (checked) next.add(key)
              else next.delete(key)
              onChange(next)
            }} />
            <span className="batch-item-cover" aria-hidden="true">
              <SourceImage address={item.thumbnail} alternatives={item.thumbnailAlternatives} source={item.url} lazy
                fallback={() => <Icon name="video" tiny />} />
            </span>
            <span className="batch-item-name">
              <span className="batch-item-title" dir="auto" title={item.title}>{item.title}</span>
              {(positionLabel || item.author) && <small className="batch-item-byline">
                {positionLabel && <span className="batch-item-number" title={item.playlistTitle ?? undefined}>{positionLabel}</span>}
                {item.author && <span className="batch-item-author" dir="auto" title={item.author}>{item.author}</span>}
              </small>}
            </span>
            <LiveBadge status={item.liveStatus} />
            {(record || duration !== null || item.viewCount != null || item.likeCount != null || item.commentCount != null || item.license || item.publishedOn || (item.availability && item.availability !== 'public') || hasMediaFilters || (until !== undefined && until > now)) && <span className="batch-item-meta">
              {record && <span className="batch-item-record">{recordLabels[record.status]}</span>}
              {dimensions && <span>{dimensions.join('×')}</span>}
              {orientation && <span>{orientationLabels[orientation]}</span>}
              {hasMediaFilters && item.subtitles.length > 0 && <span>{item.subtitles.length} 条字幕</span>}
              {mediaCountLabels(item).map(label => <span key={label} className="batch-item-views">{label}</span>)}
              {item.license && <span title={item.license}>许可 · {item.license}</span>}
              {item.availability && item.availability !== 'public' && <span>来源标注 · {sourceAvailabilityLabel(item.availability)}</span>}
              {duration !== null && <time>{formatDuration(duration)}</time>}
              {item.publishedOn && <time dateTime={item.publishedOn}>{item.publishedOn}</time>}
              {until !== undefined && until > now && <span className="batch-detail-wait">待补查</span>}
            </span>}
          </label>
          {record && record.status !== 'archived' && record.taskId && onOpenLibraryTask && <button type="button"
            className="media-link-button batch-item-action" aria-label={`${action} ${item.title}`}
            onClick={() => onOpenLibraryTask(record.taskId)}>{action}</button>}
        </div>
      })}
      {!visible.length && <p className="field-hint">当前筛选下没有条目。</p>}
    </div>
  </section>
}
