import { useEffect, useState } from 'react'
import { api, message } from './api'
import type { BatchMediaSource, OutputTrack } from './api'
import { useBackgroundTranscription } from './BackgroundTranscription'
import { DeepSeekConnectionCheck } from './DeepSeekConnectionCheck'
import { Icon } from './ui'

export function SubtitleTranslationLanguage({ bilingual, onChange }: { bilingual: boolean; onChange: (bilingual: boolean) => void }) {
  return <div className="fields"><label>译文语言
    <select value={bilingual ? 'bilingual' : 'zh'} onChange={event => onChange(event.currentTarget.value === 'bilingual')}>
      <option value="zh">简体中文</option>
      <option value="bilingual">双语 · 中文和原文</option>
    </select>
  </label></div>
}

export function SubtitleTranslationSetup({ locked, embedded, onStart }: { locked: boolean; embedded?: boolean; onStart: () => void }) {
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
    <p className="field-hint">字幕文字将发送给 DeepSeek。译文以 SRT 另存于{embedded ? '原视频' : '原字幕'}旁边，沿用字幕时间轴。</p>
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
    {ready && !editingKey && <>
      <DeepSeekConnectionCheck />
      <div className="dialog-actions">
        {background.active && <span className="field-hint">已有字幕或转写任务正在处理。</span>}
        <button type="button" className="media-link-button" onClick={() => setEditingKey(true)}>更换密钥</button>
        <button type="button" className="primary-button" disabled={background.active || locked} onClick={start}>开始后台翻译</button>
      </div>
    </>}
    {error && <p className="dialog-error" role="alert">{error}</p>}
  </>
}

export function SubtitleTranslation({ taskId, name, locked, tracks }: { taskId: string; name: string; locked: boolean; tracks?: OutputTrack[] }) {
  const background = useBackgroundTranscription()
  const [open, setOpen] = useState(false)
  const [bilingual, setBilingual] = useState(false)
  const [selected, setSelected] = useState<number>()
  const textTracks = tracks?.filter(track => track.kind === 'subtitle' && track.subtitleExport?.text)
  const track = textTracks?.find(track => track.index === selected) ?? textTracks?.find(track => track.default) ?? textTracks?.[0]
  const matches = (source?: BatchMediaSource) => Boolean(source && 'taskId' in source && source.taskId === taskId && source.name === name)
  const latest = background.jobs.find(job => job.kind === 'translation' && job.sources.some(matches))
  const result = latest?.sources.find(matches)
  const active = latest?.state === 'starting' || latest?.state === 'running' || latest?.state === 'stopping'
  const pending = active && result && !result.files.length
  const isCurrent = active && matches(latest.progress?.source)

  if (tracks && !track) return null

  return <section className="output-translation" aria-label={tracks ? '内嵌字幕翻译' : '字幕翻译'}>
    {pending ? <p role="status">{latest.state === 'stopping' ? '正在停止翻译…' :
      !isCurrent ? '等待本批翻译' : latest.progress?.percent === undefined ? '正在处理字幕…' :
        `正在翻译 · ${latest.progress.percent}%`}</p> :
      <button type="button" className="secondary-button" aria-expanded={open} disabled={locked}
        onClick={() => setOpen(!open)}><Icon name="subs" tiny />{tracks ? '翻译内嵌字幕' : '翻译字幕'}</button>}
    {result?.files[0] && <p className="detail-text">已保存 {result.files[0]}。在成品清单可预览或定位。</p>}
    {(result?.error || latest?.state === 'failed') && <p className="dialog-error" role="alert">{result?.error ?? latest?.error}</p>}
    {open && !pending && <>
      {track && <div className="fields"><label>字幕轨
        <select value={track.index} disabled={locked} onChange={event => setSelected(Number(event.currentTarget.value))}>
          {textTracks?.map(item => <option key={item.index} value={item.index}>
            第 {item.index + 1} 轨 · {item.language || '未标注语言'}{item.title && ` · ${item.title}`}
          </option>)}
        </select>
      </label></div>}
      <SubtitleTranslationLanguage bilingual={bilingual} onChange={setBilingual} />
      <SubtitleTranslationSetup locked={locked} embedded={Boolean(track)} onStart={() => {
        background.translate([{ taskId, name }], false, bilingual, track?.index)
        setOpen(false)
      }} />
    </>}
  </section>
}
