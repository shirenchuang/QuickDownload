import { useEffect, useRef, useState } from 'react'
import type { Ref } from 'react'
import { api, message } from './api'
import type { AutomaticTranscriptionOptions } from './api'
import { DeepSeekConnectionCheck } from './DeepSeekConnectionCheck'
import { automaticTranscriptionOutputs, softMp4Hint, transcriptionOutputLanguage, transcriptionTranslationOptions } from './transcription'
import type { TranscriptionOutputLanguage } from './transcription'
import type { TranscriptionReadiness } from './useTranscriptionReadiness'

export function DownloadTranscriptionOptions({ value, canVideo, model, keyReady, disabled, onChange, onSetup, onKeySaved, defaultEnabled, sectionRef }: {
  value?: AutomaticTranscriptionOptions
  canVideo: boolean
  model: TranscriptionReadiness
  keyReady?: boolean
  disabled: boolean
  onChange: (value?: AutomaticTranscriptionOptions) => void
  onSetup: () => void
  onKeySaved: () => void
  defaultEnabled?: boolean
  sectionRef?: Ref<HTMLElement>
}) {
  const [key, setKey] = useState('')
  const [editingKey, setEditingKey] = useState(false)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState('')
  const initialized = useRef(false)

  useEffect(() => {
    if (!defaultEnabled || initialized.current || keyReady === undefined) return
    initialized.current = true
    onChange({ output: 'srt', translateToChinese: keyReady })
  }, [defaultEnabled, keyReady, onChange])

  async function enableChinese() {
    if (!value?.translateToChinese || saving || !key.trim()) return
    setSaving(true)
    setError('')
    try {
      if (await api.saveDeepSeekTranslationKey(key)) {
        onKeySaved()
        setKey('')
        setEditingKey(false)
      }
    } catch (failure) {
      setError(message(failure))
    } finally {
      setSaving(false)
    }
  }

  const blocked = disabled || saving
  return <section className="download-transcription" aria-label="下载后转写设置" ref={sectionRef} tabIndex={sectionRef ? -1 : undefined}>
    <label className="checkline"><input type="checkbox" checked={Boolean(value)} disabled={blocked || (!value && keyReady === undefined)}
      onChange={event => {
        const checked = event.currentTarget.checked
        onChange(checked ? { output: 'srt', translateToChinese: keyReady === true } : undefined)
        setKey('')
        setEditingKey(false)
        setError('')
        if (checked && (model === 'needed' || model === 'unavailable')) onSetup()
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
          <select value={transcriptionOutputLanguage(value)} disabled={blocked} onChange={event => {
            onChange({ ...value, ...transcriptionTranslationOptions(event.currentTarget.value as TranscriptionOutputLanguage) })
            setKey('')
            setEditingKey(false)
            setError('')
          }}>
            <option value="original">保留原声语言</option>
            <option value="zh">简体中文（DeepSeek）</option>
            <option value="bilingual">双语 · 中文和原文（DeepSeek）</option>
          </select>
        </label>
      </div>
      {value.translateToChinese && keyReady === undefined && <p className="field-hint" role="status">正在检查 DeepSeek 配置…</p>}
      {value.translateToChinese && keyReady && !editingKey && <div className="deepseek-connection">
        <DeepSeekConnectionCheck disabled={blocked} />
        <button type="button" className="media-link-button" disabled={blocked}
          onClick={() => setEditingKey(true)}>更换密钥</button>
      </div>}
      {value.translateToChinese && (keyReady === false || editingKey) && <>
        {!editingKey && <p className="field-hint">生成中文或双语成品需要 DeepSeek 密钥。也可以改为保留原声语言。</p>}
        <div className="fields"><label>DeepSeek API 密钥
          <input type="password" value={key} maxLength={256} autoComplete="off" disabled={blocked}
            onChange={event => setKey(event.currentTarget.value)} />
        </label></div>
        {editingKey && <button type="button" className="media-link-button" disabled={blocked} onClick={() => {
          setEditingKey(false)
          setKey('')
          setError('')
        }}>取消更换</button>}
        <button type="button" className="secondary-button" disabled={blocked || !key.trim()} onClick={() => void enableChinese()}>
          {editingKey ? '更新密钥' : value.bilingual ? '保存并启用双语' : '保存并启用中文'}
        </button>
      </>}
      <p className="field-hint">下载完成后在后台转写，成品保存在原文件旁边。</p>
      {model === 'checking' && <p className="field-hint" role="status">正在检查本机转写设置…</p>}
      {(model === 'needed' || model === 'unavailable') &&
        <button type="button" className="secondary-button" disabled={blocked} onClick={onSetup}>启用语音转写</button>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
    </>}
  </section>
}
