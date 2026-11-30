import { PublicationDateFields, publicationDatesError } from './PublicationDateFields'
import type { PublicationDates } from './PublicationDateFields'
import { isSourceResolutionFloor, metadataCounts, metadataRuleError, MetadataAccessField, MetadataCountFields, MetadataLicenseField, normalizeMetadataRules, optionalNumber, SourceResolutionField, trimMetadataKeyword, VideoOrientationField } from './MediaMetadataFields'
import type { MediaMetadataRules } from './MediaMetadataFields'
import type { VideoOrientation } from './api'
import { orientationLabels } from './video-orientation'
import { qualityLabel } from './ui'
import { describeSourceSubtitleFilter, normalizeSourceSubtitleFilter, SourceSubtitleFilterField, sourceSubtitleFilterError, type SourceSubtitleFilter } from './source-subtitle-filter'

type LiveFilter = 'onDemand' | 'replay' | 'live'

export type SelectionRules = PublicationDates & MediaMetadataRules & {
  maxAge?: number
  minDurationSeconds?: number
  maxDurationSeconds?: number
  titleContains?: string
  titleExcludes?: string
  publisherContains?: string
  descriptionContains?: string
  descriptionExcludes?: string
  liveFilter?: LiveFilter
  orientation?: VideoOrientation
  minSourceResolution?: number
  sourceSubtitleFilter?: SourceSubtitleFilter
  allowUnknownOrientation?: boolean
  missingMetadata?: 'allow' | 'skip'
  filters?: string[]
}

const maxFilters = 6
const maxFilterLength = 240
const maxTermLength = 80
const titleAndPublisherFields = [
  { key: 'titleContains', label: '标题包含', example: '采访' },
  { key: 'titleExcludes', label: '标题不含', example: '预告' },
  { key: 'publisherContains', label: '发布者包含', example: '频道名称' },
] as const
const descriptionFields = [
  { key: 'descriptionContains', label: '简介包含', example: '完整课程' },
  { key: 'descriptionExcludes', label: '简介不含', example: '预告' },
] as const
const keywordFields = [...titleAndPublisherFields, ...descriptionFields]
const liveLabels: Record<LiveFilter, string> = {
  onDemand: '点播与回放',
  replay: '仅直播回放',
  live: '仅正在直播',
}
const metadataFields = [
  { label: '时长', unit: '秒', min: 'minDurationSeconds', max: 'maxDurationSeconds' },
  ...metadataCounts.map(field => ({ ...field, unit: field.field === 'commentCount' ? '条' : '次' })),
] as const
const countFormat = new Intl.NumberFormat('zh-CN')

function hasMetadataBounds(value: SelectionRules) {
  return metadataFields.some(({ min, max }) => value[min] !== undefined || value[max] !== undefined)
}

const trimKeyword = trimMetadataKeyword

function selectionError(value: SelectionRules) {
  const { maxAge, filters = [] } = value
  const datesError = publicationDatesError(value)
  if (datesError) return datesError
  const metadataError = metadataRuleError(value)
  if (metadataError) return metadataError
  if (maxAge !== undefined && (!Number.isInteger(maxAge) || maxAge < 0 || maxAge > 130)) {
    return '最高年龄分级须为 0 到 130 的整数。'
  }
  for (const { key } of keywordFields) {
    const term = value[key]
    if (term !== undefined && (typeof term !== 'string' || /\p{Cc}/u.test(term) ||
      [...(trimKeyword(term) ?? '')].length > maxTermLength)) {
      return '标题、发布者和简介关键词须为 80 字符以内的单行文字。'
    }
  }
  if (value.liveFilter !== undefined &&
    (typeof value.liveFilter !== 'string' || !Object.prototype.hasOwnProperty.call(liveLabels, value.liveFilter))) {
    return '请选择一种直播筛选方式。'
  }
  if (value.orientation !== undefined &&
    (typeof value.orientation !== 'string' || !Object.hasOwn(orientationLabels, value.orientation))) {
    return '请选择一种画面方向。'
  }
  if (value.allowUnknownOrientation !== undefined && typeof value.allowUnknownOrientation !== 'boolean') {
    return '请选择画面方向未知时的处理方式。'
  }
  if (!isSourceResolutionFloor(value.minSourceResolution)) return '请选择一种最低来源分辨率。'
  const subtitleError = sourceSubtitleFilterError(value.sourceSubtitleFilter)
  if (subtitleError) return subtitleError
  for (const { label, min, max } of metadataFields.slice(0, 1)) {
    const lower = value[min]
    const upper = value[max]
    if ([lower, upper].some(bound => bound !== undefined && (!Number.isSafeInteger(bound) || bound < 0))) {
      return label + '须为 0 或正整数。'
    }
    if (lower !== undefined && upper !== undefined && lower > upper) return '最小' + label + '不能超过最大' + label + '。'
  }
  if (value.missingMetadata !== undefined && value.missingMetadata !== 'allow' && value.missingMetadata !== 'skip') {
    return '请选择缺少时长或互动量时的处理方式。'
  }
  if (!Array.isArray(filters) || filters.some(filter => typeof filter !== 'string' || /[\u0000-\u001f\u007f-\u009f]/.test(filter))) {
    return '每行填写一条筛选表达式。'
  }
  const conditions = filters.map(filter => filter.trim()).filter(Boolean)
  if (conditions.includes('-')) return '请填写可直接执行的条件。交互式筛选符号「-」不可用。'
  if (conditions.length > maxFilters || conditions.some(filter => Array.from(filter).length > maxFilterLength)) {
    return '最多填写 6 条表达式，每条须为 240 字符以内。'
  }
  return ''
}

export function isValidSelectionRules(value: unknown) {
  return value === undefined || Boolean(value && typeof value === 'object' && !Array.isArray(value) && !selectionError(value as SelectionRules))
}

export function normalizedSelectionRules(value?: SelectionRules): SelectionRules | undefined {
  if (!value) return undefined
  const { dateFrom, dateThrough, recentDays, maxAge, minDurationSeconds, maxDurationSeconds, liveFilter, orientation, minSourceResolution } = value
  const metadata = normalizeMetadataRules(value)
  const sourceSubtitleFilter = normalizeSourceSubtitleFilter(value.sourceSubtitleFilter)
  const titleContains = trimKeyword(value.titleContains)
  const titleExcludes = trimKeyword(value.titleExcludes)
  const publisherContains = trimKeyword(value.publisherContains)
  const descriptionContains = trimKeyword(value.descriptionContains)
  const descriptionExcludes = trimKeyword(value.descriptionExcludes)
  const filters = [...new Set(value.filters?.map(filter => filter.trim()).filter(Boolean))].sort()
  const hasBounds = hasMetadataBounds(value)
  if (!dateFrom && !dateThrough && recentDays === undefined && maxAge === undefined && !hasBounds && !filters.length &&
    !titleContains && !titleExcludes && !publisherContains && !descriptionContains && !descriptionExcludes &&
    !liveFilter && !orientation && minSourceResolution === undefined && !sourceSubtitleFilter && !metadata.licenseContains && !metadata.skipRestricted) return undefined
  return {
    dateFrom, dateThrough, recentDays, maxAge, minDurationSeconds, maxDurationSeconds, ...metadata,
    titleContains, titleExcludes, publisherContains, descriptionContains, descriptionExcludes, liveFilter,
    orientation, minSourceResolution, sourceSubtitleFilter, allowUnknownOrientation: orientation && value.allowUnknownOrientation === true ? true : undefined,
    missingMetadata: hasBounds && value.missingMetadata === 'skip' ? 'skip' : undefined,
    filters: filters.length ? filters : undefined,
  }
}

export function describeSelectionRules(value?: SelectionRules) {
  if (!value) return []
  const { dateFrom, dateThrough, recentDays, maxAge, filters } = value
  const labels = []
  if (dateFrom && dateThrough) labels.push('发布日期 ' + dateFrom + ' 至 ' + dateThrough)
  else if (dateFrom) labels.push('发布日期 ≥ ' + dateFrom)
  else if (dateThrough) labels.push('发布日期 ≤ ' + dateThrough)
  if (recentDays !== undefined) labels.push(`发布日期为最近 ${recentDays} 天`)
  if (maxAge !== undefined) labels.push('最高年龄分级 ' + maxAge)
  for (const { key, label } of keywordFields) {
    const term = trimKeyword(value[key])
    if (term) labels.push(`${label}「${term}」`)
  }
  if (value.liveFilter) labels.push(liveLabels[value.liveFilter])
  if (value.orientation) labels.push(`${orientationLabels[value.orientation]} · 方向未知时${value.allowUnknownOrientation ? '保留' : '跳过'}`)
  if (value.minSourceResolution !== undefined) labels.push(`最低来源分辨率 ${qualityLabel(value.minSourceResolution)}`)
  if (value.sourceSubtitleFilter) labels.push(describeSourceSubtitleFilter(value.sourceSubtitleFilter))
  if (value.skipRestricted) labels.push('跳过来源标注为受限的作品')
  const license = trimKeyword(value.licenseContains)
  if (license) labels.push(`来源标注许可包含「${license}」`)
  for (const { label, unit, min, max } of metadataFields) {
    const lower = value[min]
    const upper = value[max]
    if (lower !== undefined && upper !== undefined) {
      labels.push(label + ' ' + countFormat.format(lower) + '–' + countFormat.format(upper) + ' ' + unit)
    } else if (lower !== undefined) labels.push(label + ' ≥ ' + countFormat.format(lower) + ' ' + unit)
    else if (upper !== undefined) labels.push(label + ' ≤ ' + countFormat.format(upper) + ' ' + unit)
  }
  if (hasMetadataBounds(value)) labels.push(value.missingMetadata === 'skip' ? '缺少所需时长或互动量时跳过' : '缺少所需时长或互动量时继续')
  if (filters?.length) labels.push(filters.length + ' 条自定义表达式')
  return labels
}

export function SelectionRulesPanel({ value = {}, onChange, disabled }: {
  value?: SelectionRules
  onChange: (value: SelectionRules) => void
  disabled: boolean
}) {
  const error = selectionError(value)
  const active = normalizedSelectionRules(value) !== undefined
  return <details className="advanced selection-options">
    <summary>下载筛选{active ? ' · 已启用' : ''}</summary>
    <fieldset disabled={disabled}>
      <div className="fields">
        {titleAndPublisherFields.map(({ key, label, example }) => <label key={key}>{label}
          <input type="text" value={value[key] ?? ''} placeholder={example} maxLength={maxTermLength * 2}
            onChange={event => onChange({ ...value, [key]: event.currentTarget.value || undefined })} />
        </label>)}
        <label>直播状态
          <select value={value.liveFilter ?? ''} onChange={event => onChange({
            ...value, liveFilter: (event.currentTarget.value || undefined) as LiveFilter | undefined,
          })}>
            <option value="">不限</option>
            {Object.entries(liveLabels).map(([key, label]) => <option key={key} value={key}>{label}</option>)}
          </select>
        </label>
      </div>
      {titleAndPublisherFields.some(({ key }) => trimKeyword(value[key])) &&
        <p className="field-hint">关键词按原文字面匹配，忽略大小写。发布者可匹配上传者或频道名称。</p>}
      <details className="metadata-rule-details">
        <summary>简介关键词{descriptionFields.some(({ key }) => trimKeyword(value[key])) ? ' · 已启用' : ''}</summary>
        <div className="fields">
          {descriptionFields.map(({ key, label, example }) => <label key={key}>{label}
            <input type="text" value={value[key] ?? ''} placeholder={example} maxLength={maxTermLength * 2}
              onChange={event => onChange({ ...value, [key]: event.currentTarget.value || undefined })} />
          </label>)}
        </div>
        <p className="field-hint">按字面匹配，忽略大小写。填写「简介包含」时，缺少简介的作品会跳过。</p>
      </details>
      {value.liveFilter === 'onDemand' && <p className="field-hint">来源未标注直播状态时保留该条目。</p>}
      <VideoOrientationField value={value.orientation} onChange={orientation =>
        onChange({ ...value, orientation, allowUnknownOrientation: orientation ? value.allowUnknownOrientation : undefined })} />
      {value.orientation && <>
        <label className="checkline"><input type="checkbox" checked={value.allowUnknownOrientation === true}
          onChange={event => onChange({ ...value, allowUnknownOrientation: event.currentTarget.checked || undefined })} />
          也保留画面方向未知的条目
        </label>
        <p className="field-hint">按来源的画面尺寸筛选，纯音频作品会跳过。</p>
      </>}
      <SourceResolutionField value={value.minSourceResolution} onChange={minSourceResolution => onChange({ ...value, minSourceResolution })} />
      {value.minSourceResolution !== undefined && <p className="field-hint">按来源视频的短边核对，尺寸无法确认时跳过。实际保存画质仍按下载画质选择。</p>}
      <SourceSubtitleFilterField value={value.sourceSubtitleFilter} onChange={sourceSubtitleFilter => onChange({ ...value, sourceSubtitleFilter })} />
      <MetadataAccessField checked={value.skipRestricted} onChange={checked => onChange({ ...value, skipRestricted: checked || undefined })} />
      {value.skipRestricted && <p className="field-hint">跳过私密、需要登录、仅订阅者和需付费权限的作品。保留未标注的条目。</p>}
      <PublicationDateFields value={value} rangeClass="fields" onChange={({ dateFrom, dateThrough, recentDays }) =>
        onChange({ ...value, dateFrom, dateThrough, recentDays })} />
      <label>最高年龄分级
        <input type="number" min={0} max={130} step={1} placeholder="不限"
          value={value.maxAge !== undefined && !Number.isNaN(value.maxAge) ? value.maxAge : ''}
          onChange={event => onChange({ ...value, maxAge: optionalNumber(event.currentTarget) })} />
      </label>
      <div className="fields">
        {([['minDurationSeconds', '最小'], ['maxDurationSeconds', '最大']] as const).map(([key, bound]) => <label key={key}>{bound}时长（秒）
          <input type="number" min={0} max={Number.MAX_SAFE_INTEGER} step={1} placeholder="不限"
            value={Number.isNaN(value[key]) ? '' : value[key] ?? ''}
            onChange={event => onChange({ ...value, [key]: optionalNumber(event.currentTarget) })} />
        </label>)}
      </div>
      <div className="fields"><MetadataCountFields field={metadataCounts[0]} rules={value} onChange={changes => onChange({ ...value, ...changes })} /></div>
      <details className="metadata-rule-details">
        <summary>点赞、评论和来源标注许可</summary>
        {metadataCounts.slice(1).map(field => <div className="fields" key={field.field}>
          <MetadataCountFields field={field} rules={value} onChange={changes => onChange({ ...value, ...changes })} />
        </div>)}
        <MetadataLicenseField rules={value} onChange={changes => onChange({ ...value, ...changes })} />
        <p className="field-hint">填写许可关键词时，只保留来源标注匹配的条目。</p>
      </details>
      {hasMetadataBounds(value) && <label>缺少所需时长或互动量时
        <select value={value.missingMetadata ?? 'allow'} onChange={event => onChange({
          ...value, missingMetadata: event.currentTarget.value === 'skip' ? 'skip' : undefined,
        })}>
          <option value="allow">继续下载</option>
          <option value="skip">跳过此条目</option>
        </select>
      </label>}
      <label>yt-dlp 筛选表达式
        <textarea rows={3} value={value.filters?.join('\n') ?? ''} spellCheck={false}
          maxLength={maxFilters * (maxFilterLength * 2 + 1)} placeholder={"title *= '采访' & !is_live"}
          onChange={event => onChange({ ...value, filters: event.currentTarget.value.split(/\r?\n/) })} />
      </label>
      <p className="field-hint">条目须通过以上条件。自定义表达式用 &amp; 组合一行的条件，多行满足任意一行即可。缺少发布日期或年龄分级时继续下载。</p>
      {error && <p className="dialog-error" role="alert">{error}</p>}
    </fieldset>
  </details>
}
