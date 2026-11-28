import type { DownloadOptions, SubscriptionSubtitleSelection, SubscriptionSubtitleSettings, SubscriptionSubtitleView } from './api'
import { advancedDefaults, writesAdvancedSidecars } from './advanced'
import { SubtitlePreferencePicker } from './LanguagePreferencePicker'
import { normalizedSubtitlePreference, subtitleSelectionModes } from './subtitle-preference'
import { isSubtitleFormat, subtitleFormats, supportsEmbeddedSubtitles } from './subtitle-formats'

export function subscriptionSubtitleView(options: DownloadOptions): SubscriptionSubtitleView | undefined {
  if (options.mode === 'audio' || options.mode === 'cover' || options.mode === 'chat') return
  const pack = options.mode === 'pack'
  const video = options.mode === 'video' || (pack && options.packVideo)
  const formats = video && !options.advanced?.chapterFilter?.trim() ?
    subtitleFormats.filter(({ id }) => supportsEmbeddedSubtitles(options.container, id)).map(({ id }) => id) : []
  let selection: SubscriptionSubtitleSelection = { kind: 'automatic' }
  const preference = normalizedSubtitlePreference(options.subtitlePreference)
  if (options.subtitleTracks?.length) selection = { kind: 'existingTracks' }
  else if (options.subtitleLanguage === '@manual') selection = { kind: 'allManual' }
  else if (options.subtitleLanguage != null) selection = { kind: 'existingTracks' }
  else if (preference) selection = { kind: 'priority', preference }
  return {
    settings: {
      saveSidecars: options.mode === 'subs' || (pack ? options.packSubtitles : options.includeSubtitles),
      embed: options.advanced?.embedSubtitles === true && formats.includes(options.subtitleFormat),
      format: options.subtitleFormat,
      selection,
    },
    canToggleSidecars: options.mode !== 'subs' &&
      (!pack || options.packVideo || options.packCover || options.packDescription || writesAdvancedSidecars(options.advanced)),
    embeddableFormats: formats,
  }
}

export function subtitleOptionsForSubscription(options: DownloadOptions, settings: SubscriptionSubtitleSettings): DownloadOptions {
  const { selection, saveSidecars, format, embed } = settings
  return {
    ...options,
    includeSubtitles: options.mode === 'video' ? saveSidecars : options.includeSubtitles,
    packSubtitles: options.mode === 'pack' ? saveSidecars : options.packSubtitles,
    subtitleFormat: format,
    advanced: options.advanced ? { ...options.advanced, embedSubtitles: embed }
      : embed ? { ...advancedDefaults, embedSubtitles: true } : undefined,
    ...(selection.kind === 'existingTracks' ? {} : {
      subtitleLanguage: selection.kind === 'allManual' ? '@manual' : null,
      subtitleTracks: undefined,
      subtitlePreference: selection.kind === 'priority' ? selection.preference : undefined,
    }),
  }
}

export function subtitleSettingsReady(settings: SubscriptionSubtitleSettings) {
  return settings.selection.kind !== 'priority' || Boolean(normalizedSubtitlePreference(settings.selection.preference))
}

export function subtitleSettingsLabel(settings: SubscriptionSubtitleSettings) {
  if (!settings.saveSidecars && !settings.embed) return '关闭'
  const format = subtitleFormats.find(choice => choice.id === settings.format)?.label ?? settings.format
  const { selection } = settings
  const mode = selection.kind === 'priority' && selection.preference.mode
  const rule = mode && mode !== 'first' ? subtitleSelectionModes.find(choice => choice.id === mode)?.label : undefined
  const language = selection.kind === 'priority' ? selection.preference.languages.join(rule ? '、' : ' → ') :
    selection.kind === 'allManual' ? '全部人工字幕' :
      selection.kind === 'existingTracks' ? '沿用已选字幕轨' : '自动选轨'
  return [settings.saveSidecars && '字幕文件', settings.embed && '内嵌字幕', format, rule, language].filter(Boolean).join(' · ')
}

export function SubscriptionSubtitleFields({ view, settings, onChange, disabled }: {
  view: SubscriptionSubtitleView
  settings: SubscriptionSubtitleSettings
  onChange: (settings: SubscriptionSubtitleSettings) => void
  disabled?: boolean
}) {
  const { saveSidecars, embed, format, selection } = settings
  const embedFormats = view.embeddableFormats
  function changeOutput(output: { saveSidecars: boolean } | { embed: boolean; format: SubscriptionSubtitleSettings['format'] }) {
    const next = { ...settings, ...output }
    if (!next.saveSidecars && !next.embed && !subtitleSettingsReady(next)) next.selection = view.settings.selection
    onChange(next)
  }

  function changeSelection(kind: SubscriptionSubtitleSelection['kind']) {
    const next: SubscriptionSubtitleSelection = kind === 'priority' ? { kind, preference: { languages: [] } } : { kind }
    onChange({ ...settings, selection: next })
  }

  return <fieldset className="subscription-rule-fields subscription-subtitle-fields" disabled={disabled}>
    <div className="subscription-subtitle-targets">
      <label className="checkline"><input type="checkbox" checked={saveSidecars} disabled={!view.canToggleSidecars}
        onChange={event => changeOutput({ saveSidecars: event.currentTarget.checked })} />另存字幕文件</label>
      {embedFormats.length > 0 && <label className="checkline"><input type="checkbox" checked={embed}
        onChange={event => {
          const checked = event.currentTarget.checked
          changeOutput({ embed: checked, format: checked && !embedFormats.includes(format) ? embedFormats[0] : format })
        }} />嵌入视频字幕轨</label>}
    </div>
    {(saveSidecars || embed) && <>
      <div className="subscription-subtitle-options">
        <label>字幕格式
          <select value={format} onChange={event => {
            const value = event.currentTarget.value
            if (isSubtitleFormat(value)) onChange({ ...settings, format: value })
          }}>
            {subtitleFormats.filter(choice => !embed || embedFormats.includes(choice.id))
              .map(choice => <option value={choice.id} key={choice.id}>{choice.label}</option>)}
          </select>
        </label>
        <label>字幕语言
          <select value={selection.kind} onChange={event => changeSelection(event.currentTarget.value as SubscriptionSubtitleSelection['kind'])}>
            <option value="automatic">自动选一条</option>
            <option value="priority">按语种优先级</option>
            <option value="allManual">全部人工字幕</option>
            {view.settings.selection.kind === 'existingTracks' && <option value="existingTracks">沿用已选字幕轨</option>}
          </select>
        </label>
      </div>
      {selection.kind === 'priority' && <SubtitlePreferencePicker value={selection.preference} initiallyOpen disabled={disabled}
        onChange={preference => onChange({ ...settings, selection: { kind: 'priority', preference: preference ?? { languages: [] } } })} />}
      {!subtitleSettingsReady(settings) && <p className="field-hint">添加至少一种字幕语言。</p>}
    </>}
  </fieldset>
}
