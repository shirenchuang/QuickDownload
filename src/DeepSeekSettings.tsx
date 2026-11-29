import { useId, useState } from 'react'
import { api, message } from './api'
import { DeepSeekConnectionCheck } from './DeepSeekConnectionCheck'
import { useDeepSeekReadiness } from './useTranscriptionReadiness'

export function DeepSeekSettings() {
  const heading = useId()
  const { configured, error: readError } = useDeepSeekReadiness(true)
  const [editing, setEditing] = useState(false)
  const [saving, setSaving] = useState(false)
  const [key, setKey] = useState('')
  const [error, setError] = useState('')

  function edit(next: boolean) {
    setEditing(next)
    setKey('')
    setError('')
  }

  async function save(nextKey: string | null) {
    if (saving) return
    setSaving(true)
    setError('')
    try {
      await api.saveDeepSeekTranslationKey(nextKey)
      edit(false)
    } catch (failure) {
      setError(message(failure))
    } finally {
      setSaving(false)
    }
  }

  return <section className="tool-panel deepseek-settings" aria-labelledby={heading}>
    <div className="tool-heading">
      <h2 id={heading}>中文翻译</h2>
      {configured !== undefined && !editing && <button type="button" className="secondary-button" onClick={() => edit(true)}>
        {configured ? '管理 DeepSeek 密钥' : '配置 DeepSeek'}
      </button>}
    </div>
    <p className="field-hint">语音在本机识别。选择中文或双语时，DeepSeek 接收识别出的文字用于翻译。</p>
    <p className="field-hint" role="status">{configured === undefined ? '正在读取配置…' : configured ?
      '已保存密钥。新建转写默认生成简体中文。' : '配置一次，新建转写就能默认生成简体中文。'}</p>
    {configured && !editing && <DeepSeekConnectionCheck />}
    {editing && <form className="deepseek-key-form" onSubmit={event => {
      event.preventDefault()
      if (key.trim()) void save(key)
    }}>
      <label className="setting-field">DeepSeek API 密钥
        <input type="password" autoComplete="off" spellCheck={false} maxLength={256} value={key}
          disabled={saving} autoFocus onChange={event => setKey(event.currentTarget.value)} />
      </label>
      <p className="field-hint">密钥保存在这台电脑的 QuickDownload 数据目录，重开应用后可继续使用。</p>
      <div className="settings-actions">
        <button type="submit" className="primary-button" disabled={saving || !key.trim()}>
          {saving ? '正在保存…' : '保存密钥'}
        </button>
        <button type="button" className="secondary-button" onClick={() => edit(false)} disabled={saving}>取消</button>
        <button type="button" className="media-link-button" disabled={saving}
          onClick={() => void api.openSourcePage('https://platform.deepseek.com/api_keys').catch(failure => setError(message(failure)))}>
          获取 API 密钥
        </button>
        {configured && <button type="button" className="media-link-button" onClick={() => void save(null)}
          disabled={saving}>移除密钥</button>}
      </div>
    </form>}
    {(error || readError) && <p className="dialog-error" role="alert">{error || readError}</p>}
  </section>
}
