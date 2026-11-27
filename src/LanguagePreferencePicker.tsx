import { useId, useState } from 'react'
import type { ReactNode } from 'react'
import type { AudioPreference, SubtitlePreference } from './api'
import { maxAudioLanguages, normalizeAudioLanguage, normalizedAudioPreference } from './audio-preference'
import { normalizedSubtitlePreference, normalizeSubtitleLanguage, subtitleSelectionModes } from './subtitle-preference'
import { Icon } from './ui'
import './audio-preference.css'

const commonLanguages: Readonly<Record<string, string>> = {
  zh: '中文', 'zh-hans': '简体中文', 'zh-hant': '繁体中文', yue: '粤语', en: '英语',
  ja: '日语', ko: '韩语', es: '西班牙语', fr: '法语', de: '德语', pt: '葡萄牙语',
  ru: '俄语', it: '意大利语', ar: '阿拉伯语', hi: '印地语', vi: '越南语', th: '泰语',
}

function languageLabel(code: string) {
  return Object.hasOwn(commonLanguages, code) ? `${commonLanguages[code]}（${code}）` : code
}

export function LanguagePreferencePicker({ value, onChange, kind = 'audio', sourceLanguages = [], disabled, inactiveReason, initiallyOpen, hideFallback, children }: {
  value?: AudioPreference
  onChange: (value: AudioPreference | undefined) => void
  sourceLanguages?: string[]
  disabled?: boolean
  inactiveReason?: string
  initiallyOpen?: boolean
  kind?: 'audio' | 'subtitle'
  hideFallback?: boolean
  children?: ReactNode
}) {
  const codeId = useId()
  const [custom, setCustom] = useState('')
  const [error, setError] = useState('')
  const preference = normalizedAudioPreference(value)
  const languages = preference?.languages ?? []
  const fallback = preference?.fallback ?? 'automatic'
  const subtitles = kind === 'subtitle'
  const label = subtitles ? '字幕语种优先级' : '音轨语言偏好'
  const languageName = subtitles ? '字幕语言' : '音轨语言'
  const automaticLabel = subtitles ? '自动选择字幕' : '自动选轨'
  const normalize = subtitles ? normalizeSubtitleLanguage : normalizeAudioLanguage
  const atLimit = languages.length >= maxAudioLanguages
  const suggested = [...new Set(sourceLanguages.flatMap(value => {
    const code = normalize(value)
    return code ? [code] : []
  }))].slice(0, 24)
  const common = Object.keys(commonLanguages).filter(code => !suggested.includes(code))

  function update(next: string[], nextFallback = fallback) {
    setError('')
    onChange(normalizedAudioPreference({ languages: next, fallback: nextFallback }))
  }

  function add(value: string) {
    if (atLimit) return false
    const code = normalize(value)
    if (!code) { setError('请输入语言代码，例如 en、zh-hans 或 pt-br。'); return false }
    if (languages.includes(code)) { setError('此语言已在列表中。'); return false }
    update([...languages, code])
    return true
  }

  function addCustom() {
    if (custom.trim() && add(custom)) setCustom('')
  }

  function move(index: number, offset: -1 | 1) {
    const next = [...languages]
    const target = index + offset
    next[index] = languages[target]
    next[target] = languages[index]
    update(next)
  }

  return <details className="audio-preference" open={initiallyOpen}>
    <summary><span><Icon name={subtitles ? 'subs' : 'audio'} tiny />{label}</span>
      <span className="audio-preference-summary">
        <span title={languages.join(' → ')}>{inactiveReason ? '手动选轨优先' : languages.length ? languages.join(' → ') : automaticLabel}</span><Icon name="chevron" tiny />
      </span>
    </summary>
    <fieldset className="audio-preference-body" disabled={disabled} aria-label={label}>
      <p>{subtitles
        ? '同语种优先人工字幕。通用代码可匹配地区变体。'
        : '按列表顺序查找，只选择首个匹配语言的一条音轨。通用代码可匹配地区变体，指定变体就按该变体查找。'}</p>
      {inactiveReason && <p className="audio-preference-inactive" role="status">{inactiveReason}</p>}
      {languages.length > 0 && <ol className="audio-language-order" aria-label={languageName + '顺序'}>
        {languages.map((code, index) => <li key={code}>
          <span className="audio-language-index">{index + 1}</span>
          <span className="audio-language-label" title={languageLabel(code)}>{languageLabel(code)}</span>
          <button className="audio-language-action" type="button" aria-label={`上移语言 ${code}`} disabled={index === 0} onClick={() => move(index, -1)}>↑</button>
          <button className="audio-language-action" type="button" aria-label={`下移语言 ${code}`} disabled={index === languages.length - 1} onClick={() => move(index, 1)}>↓</button>
          <button className="audio-language-action" type="button" aria-label={`移除语言 ${code}`} onClick={() => update(languages.filter(value => value !== code))}><Icon name="x" tiny /></button>
        </li>)}
      </ol>}
      <select aria-label={'添加常用' + languageName} value="" disabled={atLimit} onChange={event => { if (event.currentTarget.value) add(event.currentTarget.value) }}>
        <option value="">{'添加常用' + languageName + '…'}</option>
        {suggested.length > 0 && <optgroup label={subtitles ? '来源字幕' : '来源音轨'}>{suggested.map(code =>
          <option key={code} value={code} disabled={languages.includes(code)}>{languageLabel(code)}</option>)}</optgroup>}
        <optgroup label="常用语言">{common.map(code =>
          <option key={code} value={code} disabled={languages.includes(code)}>{languageLabel(code)}</option>)}</optgroup>
      </select>
      <div className="audio-language-custom">
        <label htmlFor={codeId}>自定义语言代码<input id={codeId} type="text" spellCheck={false} autoCapitalize="off"
          autoComplete="off" value={custom} placeholder="例如 pt-br" disabled={atLimit} aria-invalid={Boolean(error)}
          onChange={event => { setCustom(event.currentTarget.value); setError('') }} onKeyDown={event => {
            if (event.key !== 'Enter' || event.nativeEvent.isComposing) return
            event.preventDefault()
            if (!disabled) addCustom()
          }} /></label>
        <button className="secondary-button" type="button" disabled={atLimit || !custom.trim()} onClick={addCustom}>添加代码</button>
      </div>
      {atLimit && <p role="status">已选择 {maxAudioLanguages} 种语言，移除后可继续添加。</p>}
      {error && <p className="audio-preference-error" role="alert">{error}</p>}
      {languages.length > 0 && children}
      {languages.length > 0 && <div className="audio-preference-fallback">
        {!hideFallback && <label>无匹配时<select aria-label="无匹配时" value={fallback} onChange={event => update(languages, event.currentTarget.value === 'required' ? 'required' : 'automatic')}>
          <option value="automatic">{automaticLabel}</option>
          <option value="required">{subtitles ? '略过来源字幕' : '停止下载'}</option>
        </select></label>}
        <button className="secondary-button" type="button" onClick={() => { setCustom(''); update([]) }}>清空偏好</button>
      </div>}
    </fieldset>
  </details>
}

export function SubtitlePreferencePicker({ value, onChange, sourceLanguages, disabled, initiallyOpen }: {
  value?: SubtitlePreference
  onChange: (value?: SubtitlePreference) => void
  sourceLanguages?: string[]
  disabled?: boolean
  initiallyOpen?: boolean
}) {
  const preference = normalizedSubtitlePreference(value)
  return <LanguagePreferencePicker kind="subtitle" value={preference} sourceLanguages={sourceLanguages}
    disabled={disabled} initiallyOpen={initiallyOpen} hideFallback={preference?.mode === 'requireAll'}
    onChange={next => onChange(normalizedSubtitlePreference(next && { ...next, manualOnly: preference?.manualOnly, mode: preference?.mode }))}>
    {preference && <>
      <label>语种选取方式
        <select aria-label="语种选取方式" value={preference.mode ?? 'first'} onChange={event => {
          const mode = subtitleSelectionModes.find(choice => choice.id === event.currentTarget.value)?.id
          onChange(normalizedSubtitlePreference({ ...preference, mode }))
        }}>
          {subtitleSelectionModes.map(mode => <option value={mode.id} key={mode.id}>{mode.label}</option>)}
        </select>
      </label>
      {preference.mode === 'each' && <p>缺少的语种会略过。全部缺少时按下方规则处理。</p>}
      {preference.mode === 'requireAll' && <p>缺少任一语种时略过来源字幕，视频仍可保存。</p>}
      <label className="checkline"><input type="checkbox" checked={preference.manualOnly === true}
        onChange={event => onChange({ ...preference, manualOnly: event.currentTarget.checked || undefined })} />只使用人工字幕</label>
    </>}
  </LanguagePreferencePicker>
}
