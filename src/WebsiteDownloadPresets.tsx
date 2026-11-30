import { useId, useRef, useState } from 'react'
import type { DownloadPreset } from './Presets'
import { recommendedPreset, websitePresetKey, websitePresetLabels, type WebsitePresets } from './website-presets'

export function WebsiteDownloadPresets({ presets, defaultPresetId, rules, disabled, onChange }: {
  presets: DownloadPreset[]
  defaultPresetId: string
  rules: WebsitePresets
  disabled?: boolean
  onChange: (site: string, id: string) => void
}) {
  const [site, setSite] = useState('bilibili.com')
  const [customInput, setCustomInput] = useState('')
  const [customOpen, setCustomOpen] = useState(false)
  const [error, setError] = useState('')
  const siteId = useId()
  const presetId = useId()
  const presetSelect = useRef<HTMLSelectElement>(null)
  const sites = new Map(websitePresetLabels)
  for (const host of [...rules.keys(), site]) {
    if (!sites.has(host)) sites.set(host, host)
  }
  const choice = rules.get(site)
  const value = choice === recommendedPreset || presets.some(preset => preset.id === choice) ? choice : ''
  const globalName = presets.find(preset => preset.id === defaultPresetId)?.name ?? '推荐设置'

  function editSite() {
    const host = websitePresetKey(customInput, true)
    if (!host) {
      setError('请输入有效的网站域名或链接。')
      return
    }
    setSite(host)
    setCustomInput('')
    setCustomOpen(false)
    setError('')
    presetSelect.current?.focus()
  }

  return <details className="advanced website-download-presets">
    <summary>按网站使用下载方案</summary>
    <div className="website-preset-fields">
      <div className="setting-field">
        <label htmlFor={siteId}>网站</label>
        <select id={siteId} value={site} onChange={event => setSite(event.currentTarget.value)} disabled={disabled}>
          {[...sites].map(([host, label]) => <option key={host} value={host}>{label}{rules.get(host) ? ' · 已设置' : ''}</option>)}
        </select>
      </div>
      <div className="setting-field">
        <label htmlFor={presetId}>该网站的下载方案</label>
        <select id={presetId} ref={presetSelect} value={value} onChange={event => onChange(site, event.currentTarget.value)} disabled={disabled}>
          <option value="">沿用全局（{globalName}）</option>
          <option value={recommendedPreset}>使用推荐设置</option>
          {presets.map(preset => <option key={preset.id} value={preset.id}>{preset.name}</option>)}
        </select>
      </div>
    </div>
    <p className="field-hint">更改后立即用于新链接。同一网站的链接可共用该网站方案，混合网站的批次使用全局方案。</p>
    {customOpen ? <>
      <div className="website-preset-fields">
        <label>网站域名或链接
          <input autoFocus value={customInput} placeholder="例如 example.com" disabled={disabled} onChange={event => {
            setCustomInput(event.currentTarget.value)
            setError('')
          }} onKeyDown={event => {
            if (event.key === 'Enter' && !event.nativeEvent.isComposing) {
              event.preventDefault()
              editSite()
            }
          }} />
        </label>
        <div className="website-preset-actions">
          <button type="button" className="secondary-button" disabled={disabled || !customInput.trim()} onClick={editSite}>选择此网站</button>
          <button type="button" className="media-link-button" disabled={disabled} onClick={() => { setCustomOpen(false); setError('') }}>取消</button>
        </div>
      </div>
      {error && <p className="dialog-error" role="alert">{error}</p>}
    </> : <button type="button" className="media-link-button" disabled={disabled} onClick={() => setCustomOpen(true)}>添加网站方案</button>}
  </details>
}
