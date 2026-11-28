import { useEffect, useState } from 'react'
import { api, message } from './api'
import type { BatchMediaSource } from './api'
import { useBackgroundTranscription } from './BackgroundTranscription'
import { Icon } from './ui'

export function SubtitleTranslationSetup({ locked, onStart }: { locked: boolean; onStart: () => void }) {
  const background = useBackgroundTranscription()
  const [ready, setReady] = useState<boolean>()
  const [key, setKey] = useState('')
  const [editingKey, setEditingKey] = useState(false)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState('')

  useEffect(() => {
    let active = true
    void api.deepSeekTranslationStatus().then(ready => {
      if (active) setReady(ready)
    }, failure => {
      if (!active) return
      setReady(false)
      setError(message(failure))
    })
    return () => { active = false }
  }, [])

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
      onStart()
    } catch (failure) {
      setError(message(failure))
    }
  }

  return <>
    <p className="field-hint">字幕文字将发送给 DeepSeek。译文以 SRT 另存于各原字幕的文件夹，保留每句的出现时间。</p>
    {ready === undefined && <p className="field-hint" role="status">正在检查翻译配置…</p>}
    {(ready === false || editingKey) && <div className="fields">
      <label>DeepSeek API 密钥
        <input type="password" value={key} onChange={event => setKey(event.target.value)}
          autoComplete="off" spellCheck={false} disabled={saving} />
      </label>
      <button type="button" className="secondary-button" disabled={!key.trim() || saving} onClick={() => void save()}>
        {saving ? '正在保存…' : '保存密钥'}
      </button>
    </div>}
    {ready && !editingKey && <div className="dialog-actions">
      {background.active && <span className="field-hint">已有字幕或转写任务正在处理。</span>}
      <button type="button" className="media-link-button" onClick={() => setEditingKey(true)}>更换密钥</button>
      <button type="button" className="primary-button" disabled={background.active || locked} onClick={start}>开始后台翻译</button>
    </div>}
    {error && <p className="dialog-error" role="alert">{error}</p>}
  </>
}

export function SubtitleTranslation({ taskId, name, locked }: { taskId: string; name: string; locked: boolean }) {
  const background = useBackgroundTranscription()
  const [open, setOpen] = useState(false)
  const matches = (source?: BatchMediaSource) => Boolean(source && 'taskId' in source && source.taskId === taskId && source.name === name)
  const latest = background.jobs.find(job => job.work.kind === 'translation' && job.sources.some(matches))
  const result = latest?.receipt?.results.find(matches)
  const finished = latest?.progress?.finished ?? 0
  const active = latest?.state === 'starting' || latest?.state === 'running' || latest?.state === 'stopping'
  const pending = active && latest.sources.slice(finished).some(matches)
  const isCurrent = active && matches(latest.sources[finished])

  return <section className="output-translation" aria-label="字幕翻译">
    {pending ? <p role="status">{latest.state === 'stopping' ? '正在停止翻译…' :
      !isCurrent ? '等待本批翻译' : latest.progress?.percent === undefined ? '正在处理字幕…' :
        `正在翻译 · ${latest.progress.percent}%`}</p> :
      <button type="button" className="secondary-button" aria-expanded={open} disabled={locked}
        onClick={() => setOpen(!open)}><Icon name="subs" tiny />翻译成简体中文</button>}
    {result?.output && <p className="detail-text">已保存 {result.output}。在成品清单可预览或定位。</p>}
    {(result?.error || latest?.state === 'failed') && <p className="dialog-error" role="alert">{result?.error ?? latest?.error}</p>}
    {open && !pending && <SubtitleTranslationSetup locked={locked} onStart={() => {
      background.translate([{ taskId, name }], false)
      setOpen(false)
    }} />}
  </section>
}
