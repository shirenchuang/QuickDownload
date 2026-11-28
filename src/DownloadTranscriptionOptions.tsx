import { useEffect, useRef, useState } from 'react'
import { api, message } from './api'
import type { AutomaticTranscriptionOptions } from './api'
import { automaticTranscriptionOutputs, softMp4Hint } from './transcription'

export function DownloadTranscriptionOptions({ value, canVideo, ready, disabled, onChange, onSetup, defaultEnabled, onReadyChange }: {
  value?: AutomaticTranscriptionOptions
  canVideo: boolean
  ready: boolean
  disabled: boolean
  onChange: (value?: AutomaticTranscriptionOptions) => void
  onSetup: () => void
  defaultEnabled?: boolean
  onReadyChange?: (ready: boolean) => void
}) {
  const [keyReady, setKeyReady] = useState<boolean>()
  const [editingKey, setEditingKey] = useState(false)
  const [key, setKey] = useState('')
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState('')
  const initialized = useRef(false)

  useEffect(() => {
    let current = true
    void api.deepSeekTranslationStatus().then(
      configured => { if (current) setKeyReady(configured) },
      () => { if (current) setKeyReady(false) },
    )
    return () => { current = false }
  }, [])

  useEffect(() => {
    if (!defaultEnabled || initialized.current || keyReady === undefined) return
    initialized.current = true
    onChange({ output: 'srt', translateToChinese: keyReady })
  }, [defaultEnabled, keyReady, onChange])

  const canSave = keyReady !== undefined && !saving && !editingKey &&
    (!value || (ready && (!value.translateToChinese || keyReady)))
  useEffect(() => { onReadyChange?.(canSave) }, [canSave, onReadyChange])

  async function enableChinese() {
    if (!value || saving || !key.trim()) return
    setSaving(true)
    setError('')
    try {
      if (await api.saveDeepSeekTranslationKey(key)) {
        setKeyReady(true)
        onChange({ ...value, translateToChinese: true })
        setEditingKey(false)
        setKey('')
      }
    } catch (failure) {
      setError(message(failure))
    } finally {
      setSaving(false)
    }
  }

  const blocked = disabled || saving
  return <section className="download-transcription" aria-label="下载后转写设置">
    <label className="checkline"><input type="checkbox" checked={Boolean(value)} disabled={blocked || keyReady === undefined}
      onChange={event => {
        const checked = event.currentTarget.checked
        onChange(checked ? { output: 'srt', translateToChinese: keyReady === true } : undefined)
        setEditingKey(false)
        setKey('')
        setError('')
        if (checked && !ready) onSetup()
      }} />下载后转写</label>
    {value && <>
      <div className="fields">
        <label>转写成品
          <select value={value.output} disabled={blocked} onChange={event =>
            onChange({ ...value, output: event.currentTarget.value as AutomaticTranscriptionOptions['output'] })}>
            {Object.entries(automaticTranscriptionOutputs).filter(([id]) => canVideo || id === value.output ||
              id === 'srt' || id === 'txt').map(([id, label]) => <option key={id} value={id}>{label}</option>)}
          </select>
          {value.output === 'softMp4' && <small className="field-hint">{softMp4Hint}</small>}
        </label>
        <label>转写成品语言
          <select value={editingKey || value.translateToChinese ? 'zh' : 'original'} disabled={blocked} onChange={event => {
            const chinese = event.currentTarget.value === 'zh'
            if (chinese && keyReady !== true) setEditingKey(true)
            else {
              setEditingKey(false)
              setKey('')
              onChange({ ...value, translateToChinese: chinese })
            }
          }}>
            <option value="original">保留原声语言</option>
            <option value="zh">简体中文（DeepSeek）</option>
          </select>
        </label>
      </div>
      {(editingKey || (value.translateToChinese && keyReady === false)) && <>
        <div className="fields"><label>DeepSeek API 密钥
          <input type="password" value={key} maxLength={256} autoComplete="off" disabled={blocked}
            onChange={event => setKey(event.currentTarget.value)} />
        </label></div>
        <button type="button" className="secondary-button" disabled={blocked || !key.trim()} onClick={() => void enableChinese()}>保存并启用中文</button>
      </>}
      <p className="field-hint">下载完成后在后台转写，成品保存在原文件旁边。</p>
      {!ready && <button type="button" className="secondary-button" disabled={blocked} onClick={onSetup}>启用语音转写</button>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
    </>}
  </section>
}
