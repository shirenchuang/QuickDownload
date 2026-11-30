import { useId } from 'react'
import { normalizeSubtitleLanguage } from './subtitle-preference'

const subtitleKinds = { any: '有字幕', manual: '有人工字幕', automatic: '有自动字幕', none: '无字幕' }
export type SourceSubtitleFilter = { kind: keyof typeof subtitleKinds; language?: string }

export function sourceSubtitleFilterError(value: unknown) {
  if (value === undefined) return ''
  if (!value || typeof value !== 'object' || !('kind' in value) || typeof value.kind !== 'string' ||
    !Object.hasOwn(subtitleKinds, value.kind) || Object.keys(value).some(key => key !== 'kind' && key !== 'language')) {
    return '请选择一种来源字幕条件。'
  }
  if ('language' in value && value.language !== undefined &&
    (typeof value.language !== 'string' || !normalizeSubtitleLanguage(value.language))) {
    return '字幕筛选需要有效的语言代码，例如 zh、en-US 或 ja。'
  }
  return ''
}

export function normalizeSourceSubtitleFilter(value?: SourceSubtitleFilter): SourceSubtitleFilter | undefined {
  return value && { kind: value.kind, language: value.language ? normalizeSubtitleLanguage(value.language) ?? undefined : undefined }
}

export function describeSourceSubtitleFilter(value: SourceSubtitleFilter) {
  return subtitleKinds[value.kind] + (value.language ? ` · ${value.language}` : '')
}

export function SourceSubtitleFilterField({ value, onChange, defaultLabel = '不限' }: {
  value?: SourceSubtitleFilter
  onChange: (value?: SourceSubtitleFilter) => void
  defaultLabel?: string
}) {
  const languages = useId()
  return <>
    <label>来源字幕
      <select value={value?.kind ?? ''} onChange={event => {
        const kind = event.currentTarget.value as SourceSubtitleFilter['kind'] | ''
        onChange(kind ? { kind, language: value?.language } : undefined)
      }}>
        <option value="">{defaultLabel}</option>
        {Object.entries(subtitleKinds).map(([kind, label]) => <option key={kind} value={kind}>{label}</option>)}
      </select>
    </label>
    {value && <>
      <label>筛选字幕语种
        <input type="text" list={languages} value={value.language ?? ''} maxLength={35} placeholder="不限，例如 zh 或 en"
          onChange={event => onChange({ ...value, language: event.currentTarget.value || undefined })} />
        <datalist id={languages}>
          <option value="zh" label="中文" /><option value="en" label="英语" /><option value="ja" label="日语" />
          <option value="ko" label="韩语" /><option value="fr" label="法语" /><option value="es" label="西班牙语" />
        </datalist>
      </label>
      <p className="field-hint">按作品已有的字幕筛选。弹幕和直播聊天单独处理。</p>
    </>}
  </>
}
