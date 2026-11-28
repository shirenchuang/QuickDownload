import { useState } from 'react'
import { api, message } from './api'
import { useBackgroundTranscription } from './BackgroundTranscription'
import { Icon } from './ui'

export function SubtitleTranslation({ taskId, name, locked }: { taskId: string; name: string; locked: boolean }) {
  const background = useBackgroundTranscription()
  const [open, setOpen] = useState(false)
  const [ready, setReady] = useState<boolean>()
  const [key, setKey] = useState('')
  const [editingKey, setEditingKey] = useState(false)
  const [checking, setChecking] = useState(false)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState('')
  const latest = background.jobs.find(job => job.work.kind === 'translation' &&
    job.work.source.taskId === taskId && job.work.source.name === name)
  const result = latest?.receipt?.results[0]?.output
  const running = latest?.state === 'starting' || latest?.state === 'running' || latest?.state === 'stopping'

  async function toggle() {
    if (open) {
      setOpen(false)
      setKey('')
      setEditingKey(false)
      return
    }
    setOpen(true)
    setChecking(true)
    setError('')
    try {
      setReady(await api.deepSeekTranslationStatus())
    } catch (failure) {
      setReady(false)
      setError(message(failure))
    } finally {
      setChecking(false)
    }
  }

  async function save() {
    setSaving(true)
    setError('')
    try {
      setReady(await api.saveDeepSeekTranslationKey(key.trim()))
      setKey('')
      setEditingKey(false)
    } catch (failure) {
      setError(message(failure))
    } finally {
      setSaving(false)
    }
  }

  function start() {
    setError('')
    try {
      background.translate({ taskId, name })
      setOpen(false)
    } catch (failure) {
      setError(message(failure))
    }
  }

  return <section className="output-translation" aria-label="字幕翻译">
    {running ? <p role="status">{latest?.state === 'stopping' ? '正在停止翻译…' :
      latest?.progress?.percent === undefined ? '正在准备翻译…' : `正在翻译 · ${latest.progress.percent}%`}</p> :
      <button type="button" className="secondary-button" aria-expanded={open} disabled={locked || checking || saving}
        onClick={() => void toggle()}><Icon name="subs" tiny />翻译成简体中文</button>}
    {result && <p className="detail-text">已保存 {result}。在成品清单可预览或定位。</p>}
    {latest?.state === 'failed' && <p className="dialog-error" role="alert">{latest.error}</p>}
    {open && <>
      <p className="field-hint">字幕文字将发送给 DeepSeek。译文以 SRT 另存于原字幕所在文件夹，保留每句的出现时间。</p>
      {checking && <p className="field-hint" role="status">正在检查翻译配置…</p>}
      {(ready === false || editingKey) && !checking && <div className="fields">
        <label>DeepSeek API 密钥
          <input type="password" value={key} onChange={event => setKey(event.target.value)}
            autoComplete="off" spellCheck={false} disabled={saving || locked} />
        </label>
        <button type="button" className="secondary-button" disabled={!key.trim() || saving || locked} onClick={() => void save()}>
          {saving ? '正在保存…' : '保存密钥'}
        </button>
      </div>}
      {ready && !checking && !editingKey && <div className="dialog-actions">
        {background.active && <span className="field-hint">已有字幕或转写任务正在处理。</span>}
        <button type="button" className="media-link-button" disabled={locked} onClick={() => setEditingKey(true)}>更换密钥</button>
        <button type="button" className="primary-button" disabled={background.active || locked} onClick={start}>开始后台翻译</button>
      </div>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
    </>}
  </section>
}
