import { useState } from 'react'
import type { FormEvent } from 'react'
import { message } from './api'
import type { SubscriptionPreviewRequest, SubscriptionRules as Rules } from './api'
import { PublicationDateFields } from './PublicationDateFields'
import { isSourceResolutionFloor, metadataCounts, metadataRuleError, MetadataAccessField, MetadataCountFields, MetadataLicenseField, SourceResolutionField, VideoOrientationField } from './MediaMetadataFields'
import { SubscriptionPreview } from './SubscriptionPreview'
import { Modal } from './ui'
import { SourceSubtitleFilterField, sourceSubtitleFilterError } from './source-subtitle-filter'

export const defaultRules: Rules = {
  scanLimit: 100,
  stopAfterKnown: null,
  includeTitles: '',
  excludeTitles: '',
  minDuration: null,
  maxDuration: null,
  publishedAfter: null,
  publishedBefore: null,
  includeUnknown: false,
  livePolicy: 'replay',
}

const livePolicies = {
  onAir: ['开播时保存', '可录制的媒体在开播后入队。仅字幕等导出会等待回放。'],
  replay: ['等待回放', '直播结束、回放可用后再加入队列。'],
  exclude: ['跳过直播及回放', '只保存日常发布的内容。'],
} as const

const descriptionFields = [
  { key: 'descriptionContains', label: '简介包含', example: '完整课程' },
  { key: 'descriptionExcludes', label: '简介不含', example: '预告' },
] as const

function descriptionRuleError(rules: Rules) {
  return descriptionFields.some(({ key }) => {
    const keyword = rules[key] ?? ''
    return /\p{Cc}/u.test(keyword) || [...keyword.trim()].length > 80
  }) ? '简介关键词须为 80 字符以内的单行文字。' : ''
}

export function subscriptionRuleError(rules: Rules) {
  if (!isSourceResolutionFloor(rules.minSourceResolution)) return '请选择一种最低来源分辨率。'
  return metadataRuleError(rules) || descriptionRuleError(rules) || sourceSubtitleFilterError(rules.sourceSubtitleFilter)
}

function RulesFields({ rules, onChange, disabled }: { rules: Rules; onChange: (rules: Rules) => void; disabled?: boolean }) {
  function set<K extends keyof Rules>(field: K, value: Rules[K]) {
    onChange({ ...rules, [field]: value })
  }
  const livePolicy = rules.livePolicy ?? 'onAir'
  const metadataError = metadataRuleError(rules)
  const descriptionError = descriptionRuleError(rules)

  return <fieldset className="subscription-rule-fields" disabled={disabled}>
    <div className="subscription-fields">
      <label>每次扫描范围（前多少项）
        <input type="number" min={1} max={1000} required value={rules.scanLimit || ''} onChange={event => set('scanLimit', Number(event.target.value))} />
      </label>
    </div>
    <label className="checkline">
      <input type="checkbox" checked={rules.stopAfterKnown != null} onChange={event =>
        set('stopAfterKnown', event.target.checked ? Math.min(5, Math.max(1, rules.scanLimit)) : null)} />
      遇到连续已检查条目时提前结束
    </label>
    {rules.stopAfterKnown != null && <>
      <label>连续已检查多少项
        <input type="number" min={1} max={rules.scanLimit} required value={rules.stopAfterKnown || ''}
          onChange={event => set('stopAfterKnown', Number(event.target.value))} />
      </label>
      <p className="field-hint">适用于条目链接稳定且从新到旧排列的来源。置顶或重排的条目可以用「完整扫描」检查。距上次完整扫描满 24 小时后，下一次检查也会扫描完整范围。</p>
    </>}
    <label>直播内容
      <select aria-label="直播内容" value={livePolicy} onChange={event => {
        const value = event.currentTarget.value as keyof typeof livePolicies
        set('livePolicy', value)
      }}>
        {Object.entries(livePolicies).map(([value, [label]]) => <option key={value} value={value}>{label}</option>)}
      </select>
    </label>
    <p className="field-hint">{livePolicies[livePolicy][1]}</p>
    <VideoOrientationField value={rules.orientation} onChange={value => set('orientation', value)} />
    <SourceResolutionField value={rules.minSourceResolution} onChange={value => set('minSourceResolution', value)} />
    {rules.minSourceResolution !== undefined && <p className="field-hint">按视频短边核对，无法确认达标时跳过。下载设置也有最低来源分辨率时，采用较高的一项。</p>}
    <SourceSubtitleFilterField value={rules.sourceSubtitleFilter} defaultLabel="沿用下载设置"
      onChange={value => set('sourceSubtitleFilter', value)} />
    {sourceSubtitleFilterError(rules.sourceSubtitleFilter) && <p className="dialog-error" role="alert">{sourceSubtitleFilterError(rules.sourceSubtitleFilter)}</p>}
    <MetadataAccessField checked={rules.skipRestricted} onChange={checked => set('skipRestricted', checked || undefined)} />
    {rules.skipRestricted && <p className="field-hint">使用来源的访问权限标注。未标注的条目会保留。</p>}
    <div className="subscription-fields">
      <label>标题包含
        <input type="text" maxLength={200} value={rules.includeTitles} onChange={event => set('includeTitles', event.target.value)} placeholder="例如 访谈，播客" />
      </label>
      <label>标题排除
        <input type="text" maxLength={200} value={rules.excludeTitles} onChange={event => set('excludeTitles', event.target.value)} placeholder="例如 预告，花絮" />
      </label>
    </div>
    <p className="field-hint">多个关键词用逗号隔开，包含和排除各自匹配任一词。</p>
    <details className="metadata-rule-details">
      <summary>简介关键词{descriptionFields.some(({ key }) => rules[key]?.trim()) ? ' · 已启用' : ''}</summary>
      <div className="subscription-fields">
        {descriptionFields.map(({ key, label, example }) => <label key={key}>{label}
          <input type="text" maxLength={160} value={rules[key] ?? ''} placeholder={example}
            onChange={event => set(key, event.currentTarget.value || undefined)} />
        </label>)}
      </div>
      <p className="field-hint">按字面匹配，忽略大小写。填写「简介包含」时，缺少简介的作品会跳过。</p>
      {descriptionError && <p className="dialog-error" role="alert">{descriptionError}</p>}
    </details>
    <div className="subscription-fields">
      <label>最短时长（秒）
        <input type="number" min={1} max={31536000} value={rules.minDuration ?? ''} onChange={event => set('minDuration', event.target.value ? event.target.valueAsNumber : null)} />
      </label>
      <label>最长时长（秒）
        <input type="number" min={1} max={31536000} value={rules.maxDuration ?? ''} onChange={event => set('maxDuration', event.target.value ? event.target.valueAsNumber : null)} />
      </label>
    </div>
    <PublicationDateFields rangeClass="subscription-fields"
      value={{ dateFrom: rules.publishedAfter ?? undefined, dateThrough: rules.publishedBefore ?? undefined, recentDays: rules.recentDays }}
      onChange={({ dateFrom, dateThrough, recentDays }) => onChange({
        ...rules, publishedAfter: dateFrom ?? null, publishedBefore: dateThrough ?? null, recentDays,
      })} />
    <details className="metadata-rule-details" onInvalid={event => { event.currentTarget.open = true }}>
      <summary>互动量和来源标注许可</summary>
      {metadataCounts.map(field => <div className="subscription-fields" key={field.field}>
        <MetadataCountFields field={field} rules={rules} onChange={changes => onChange({ ...rules, ...changes })} />
      </div>)}
      <MetadataLicenseField rules={rules} onChange={changes => onChange({ ...rules, ...changes })} />
      <p className="field-hint">低于互动下限的新条目会在扫描范围内继续检查。填写许可关键词时，需要来源标注匹配。</p>
      {metadataError && <p className="dialog-error" role="alert">{metadataError}</p>}
    </details>
    <label className="checkline">
      <input type="checkbox" checked={rules.includeUnknown} onChange={event => set('includeUnknown', event.target.checked)} />
      也保留缺少所需日期、时长、互动量或画面方向的条目
    </label>
  </fieldset>
}

export function SubscriptionRulesPicker({ rules, onChange }: { rules: Rules; onChange: (rules: Rules) => void }) {
  return <details className="subscription-rule-picker" onInvalid={event => { event.currentTarget.open = true }}>
    <summary>筛选规则与扫描范围</summary>
    <RulesFields rules={rules} onChange={onChange} />
  </details>
}

export function EditSubscriptionRules({ subscriptionId, initial, onClose, onSave }:
  { subscriptionId: string; initial: Rules; onClose: () => void; onSave: (rules: Rules, recheckExisting: boolean) => Promise<void> }) {
  const [rules, setRules] = useState(initial)
  const [recheckExisting, setRecheckExisting] = useState(false)
  const [error, setError] = useState('')
  const [saving, setSaving] = useState(false)
  const [preview, setPreview] = useState<SubscriptionPreviewRequest>()
  const canSubmit = !saving && !subscriptionRuleError(rules)
  async function submit(event: FormEvent) {
    event.preventDefault()
    if (!canSubmit) return
    setError('')
    setSaving(true)
    try {
      await onSave(rules, recheckExisting)
      onClose()
    } catch (failure) {
      setError(message(failure))
    } finally {
      setSaving(false)
    }
  }

  if (preview) return <SubscriptionPreview request={preview} onClose={() => setPreview(undefined)} />

  return <Modal title="编辑订阅筛选规则" className="subscription-preference-dialog" onClose={onClose} closeDisabled={saving}>
    <form className="subscription-rule-edit" onSubmit={event => void submit(event)}>
      <div className="subscription-preference-body">
        <RulesFields rules={rules} onChange={setRules} disabled={saving} />
        <label className="checkline">
          <input type="checkbox" checked={recheckExisting} disabled={saving} onChange={event => setRecheckExisting(event.target.checked)} />
          下一次检查也处理符合规则的已有条目
        </label>
        {rules.scanLimit > initial.scanLimit && !recheckExisting &&
          <p className="field-hint">扩大扫描范围后，首次检查用来建立新范围的基线。</p>}
        {error && <p className="dialog-error" role="alert">{error}</p>}
      </div>
      <div className="dialog-actions">
        <button type="button" className="secondary-button" disabled={saving} onClick={onClose}>取消</button>
        <button type="button" className="secondary-button" disabled={!canSubmit} onClick={event => {
          if (event.currentTarget.form?.reportValidity()) setPreview({
            kind: 'saved', id: subscriptionId, changes: { rules, recheckExisting },
          })
        }}>预览修改</button>
        <button type="submit" className="primary-button" disabled={!canSubmit}>保存规则</button>
      </div>
    </form>
  </Modal>
}
