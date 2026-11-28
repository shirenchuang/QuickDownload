import { useEffect, useMemo, useState } from 'react'
import type { FormEvent, ReactNode } from 'react'
import { api, message, safeWebUrl } from './api'
import type { AudioPreference, DownloadOptions, NewSubscription, PlaylistPageInfo, Subscription, SubscriptionDestination, SubscriptionOrigin, SubscriptionPreviewRequest, SubscriptionSubtitleSettings, SubscriptionSubtitleView, Task } from './api'
import { LanguagePreferencePicker } from './LanguagePreferencePicker'
import { metadataRuleError } from './MediaMetadataFields'
import { normalizedAudioPreference } from './audio-preference'
import { defaultRules, EditSubscriptionRules, SubscriptionRulesPicker } from './SubscriptionRules'
import { SubscriptionFiles } from './SubscriptionFiles'
import { SubscriptionHistory } from './SubscriptionHistory'
import { scanReason, SubscriptionPreview } from './SubscriptionPreview'
import { defaultSubscriptionDestination, SubscriptionDestinationFields, subscriptionDestinationLabel, subscriptionDestinationReady } from './SubscriptionDestination'
import { SubscriptionSubtitleFields, subscriptionSubtitleView, subtitleOptionsForSubscription, subtitleSettingsLabel, subtitleSettingsReady } from './SubscriptionSubtitles'
import { Icon, Modal } from './ui'
import { needsTaskAttention } from './task-origin'
import type { SubscriptionTaskView } from './task-origin'
import { orientationLabels } from './video-orientation'
import './subscriptions.css'

const modes = { video: '视频', audio: '音频', subs: '字幕', cover: '封面', pack: '素材包', chat: '回放聊天' }
const intervals = [[15, '每 15 分钟'], [30, '每 30 分钟'], [60, '每小时'], [180, '每 3 小时'], [720, '每 12 小时'], [1440, '每天']] as const
const dateFormat = new Intl.DateTimeFormat('zh-CN', { dateStyle: 'short', timeStyle: 'short' })

export function Subscriptions({ options, defaultDestination, tasks, initialSource, onOpenTasks, onOpenBatch }: {
  options: DownloadOptions
  defaultDestination: string
  tasks: Task[]
  initialSource?: Pick<PlaylistPageInfo, 'title' | 'sourceUrl'>
  onOpenTasks: (origin: SubscriptionOrigin, view: SubscriptionTaskView) => void
  onOpenBatch: (id: string, target: SubscriptionTaskView) => void
}) {
  const [entries, setEntries] = useState<Subscription[] | null>(null)
  const [name, setName] = useState(() => Array.from(initialSource?.title ?? '').slice(0, 100).join(''))
  const [url, setUrl] = useState(initialSource?.sourceUrl ?? '')
  const [interval, setIntervalMinutes] = useState(60)
  const [downloadExisting, setDownloadExisting] = useState(false)
  const [rules, setRules] = useState(defaultRules)
  const [destination, setDestination] = useState<SubscriptionDestination>(defaultSubscriptionDestination)
  const [audioDraft, setAudioDraft] = useState<{ value?: AudioPreference } | null>(null)
  const [subtitleDraft, setSubtitleDraft] = useState<{ key: string; value: SubscriptionSubtitleSettings } | null>(null)
  const [editing, setEditing] = useState<Subscription | null>(null)
  const [editingAudio, setEditingAudio] = useState<Subscription | null>(null)
  const [editingSubtitles, setEditingSubtitles] = useState<Subscription | null>(null)
  const [editingDestination, setEditingDestination] = useState<Subscription | null>(null)
  const [busy, setBusy] = useState<string | null>(null)
  const [error, setError] = useState('')
  const [fileStatus, setFileStatus] = useState('')
  const [confirmRemove, setConfirmRemove] = useState<string | null>(null)
  const [preview, setPreview] = useState<SubscriptionPreviewRequest>()
  const [history, setHistory] = useState<Subscription>()
  const hasMedia = options.mode === 'audio' || options.mode === 'video' || (options.mode === 'pack' && options.packVideo)
  const usesManualTracks = Boolean(options.advanced?.formatSelector?.trim())
  const audioPreference = normalizedAudioPreference(audioDraft ? audioDraft.value : options.audioPreference)
  const subtitleView = subscriptionSubtitleView(options)
  const subtitleKey = JSON.stringify([options.mode, subtitleView, options.subtitleTracks, options.subtitleLanguage])
  const subtitleSettings = subtitleDraft?.key === subtitleKey ? subtitleDraft.value : subtitleView?.settings
  const ready = (!subtitleSettings || subtitleSettingsReady(subtitleSettings)) && subscriptionDestinationReady(destination) && !metadataRuleError(rules)
  const taskCounts = useMemo(() => {
    const counts = new Map<string, Record<SubscriptionTaskView, number>>()
    for (const task of tasks) {
      for (const origin of task.subscriptionOrigins ?? []) {
        const count = counts.get(origin.id) ?? { queue: 0, attention: 0, history: 0 }
        if (task.status === 'done') count.history += 1
        else count.queue += 1
        if (needsTaskAttention(task)) count.attention += 1
        counts.set(origin.id, count)
      }
    }
    return counts
  }, [tasks])

  useEffect(() => {
    let mounted = true
    let loading = false
    const refresh = async () => {
      if (loading) return
      loading = true
      try {
        const next = await api.subscriptions()
        if (mounted) setEntries(next)
      } catch (failure) {
        if (mounted) setError(message(failure))
      } finally {
        loading = false
      }
    }
    void refresh()
    const timer = window.setInterval(() => void refresh(), 1600)
    return () => { mounted = false; window.clearInterval(timer) }
  }, [])

  async function run(key: string, action?: () => Promise<unknown>) {
    setBusy(key)
    setError('')
    try {
      await action?.()
      setEntries(await api.subscriptions())
    } catch (failure) {
      setError(message(failure))
    } finally {
      setBusy(null)
    }
  }

  function subscriptionDraft(): NewSubscription | undefined {
    const parsed = safeWebUrl(url.trim())
    if (!parsed) { setError('请输入完整的频道、合集、播放列表或 RSS 链接。'); return }
    const nextOptions = { ...options, start: null, end: null, clips: undefined, fastClip: false,
      audioPreference: hasMedia && !usesManualTracks ? audioPreference : undefined }
    return {
      name, url: parsed, intervalMinutes: interval, downloadExisting, rules, destination,
      options: subtitleSettings ? subtitleOptionsForSubscription(nextOptions, subtitleSettings) : nextOptions,
    }
  }

  async function saveSubscription(input: NewSubscription) {
    await api.addSubscription(input)
    setUrl('')
    setName('')
    setRules(defaultRules)
    setDestination(defaultSubscriptionDestination)
    setAudioDraft(null)
    setSubtitleDraft(null)
  }

  async function add(event: FormEvent) {
    event.preventDefault()
    if (busy !== null || !ready) return
    const input = subscriptionDraft()
    if (input) await run('add', () => saveSubscription(input))
  }

  const previewItem = preview?.kind === 'saved' ? entries?.find(item => item.id === preview.id) : undefined

  return <section className="subscriptions-view">
    <div className="heading"><h1>来源订阅</h1>
      <SubscriptionFiles entries={entries ?? []} disabled={entries === null || busy !== null}
        onImported={({ added, skipped }) => {
          setFileStatus('已导入 ' + added + ' 个订阅' + (skipped ? ' · 跳过 ' + skipped + ' 个' : ''))
          void run('import')
        }}
        onExported={count => setFileStatus('已导出 ' + count + ' 个订阅')} />
    </div>
    {fileStatus && <p className="detail-text" role="status">{fileStatus}</p>}
    <form className="settings-form subscription-form" onSubmit={add}>
      <div className="subscription-fields">
        <label>来源名称<input value={name} onChange={event => setName(event.target.value)} placeholder="例如 创作者参考频道" maxLength={100} /></label>
        <label>检查频率<select value={interval} onChange={event => setIntervalMinutes(Number(event.target.value))}>
          {intervals.map(([value, label]) => <option key={value} value={value}>{label}</option>)}
        </select></label>
      </div>
      <label>博主主页、频道、合集、播放列表或 RSS 链接<input required type="url" value={url} onChange={event => setUrl(event.target.value)} placeholder="https://…" /></label>
      <label className="checkline"><input type="checkbox" checked={downloadExisting} onChange={event => setDownloadExisting(event.target.checked)} />首次检查时也下载已有条目</label>
      <details className="subscription-rule-picker subscription-destination-picker">
        <summary>保存位置 <span>{subscriptionDestinationLabel(destination)}</span></summary>
        <SubscriptionDestinationFields value={destination} defaultPath={defaultDestination} disabled={busy !== null} onChange={setDestination} />
      </details>
      <SubscriptionRulesPicker rules={rules} onChange={setRules} />
      {hasMedia && <LanguagePreferencePicker value={audioPreference} onChange={value => setAudioDraft({ value })}
        disabled={busy !== null || usesManualTracks}
        inactiveReason={usesManualTracks ? '当前配置使用手动选轨。请在右侧恢复自动选轨后设置订阅的语言偏好。' : undefined} />}
      {subtitleView && subtitleSettings && <details className="subscription-rule-picker subscription-subtitle-picker">
        <summary>字幕设置 <span>{subtitleSettingsLabel(subtitleSettings)}</span></summary>
        <SubscriptionSubtitleFields view={subtitleView} settings={subtitleSettings} disabled={busy !== null}
          onChange={value => setSubtitleDraft({ key: subtitleKey, value })} />
      </details>}
      <div className="subscription-submit">
        <button className="primary-button" type="submit" disabled={busy !== null || !ready}><Icon name="plus" />添加订阅</button>
        <button className="secondary-button" type="button" aria-haspopup="dialog" disabled={busy !== null || !ready || !url.trim()}
          onClick={() => {
            const input = subscriptionDraft()
            if (input) { setError(''); setPreview({ kind: 'draft', input }) }
          }}><Icon name="list" tiny />预览首次检查</button>
        <span className="field-hint">应用运行时检查更新，使用右侧的「{modes[options.mode]}」配置。</span>
      </div>
    </form>
    {error && <p className="dialog-error" role="alert">{error}</p>}
    <div className="subscription-list">
      {entries === null && !error && <p className="empty-list">正在读取来源订阅…</p>}
      {entries?.length === 0 && <p className="empty-list">添加常看的频道、播放列表或播客 RSS，新内容会自动进入下载队列。</p>}
      {entries?.map(item => {
        const intervalLabel = intervals.find(([value]) => value === item.intervalMinutes)?.[1] ?? item.intervalMinutes + ' 分钟'
        const checked = item.lastCheckedAt ? dateFormat.format(new Date(item.lastCheckedAt * 1000)) : '等待首次检查'
        const reason = scanReason(item.lastScanEnd)
        const counts = taskCounts.get(item.id)
        const preference = normalizedAudioPreference(item.audioPreference)
        const until = item.rateLimitedUntil
        const cooling = until !== undefined && until > Date.now() / 1000
        return <article className="subscription-card" key={item.id}>
          <div className="subscription-identity">
            <div><h2>{item.name}</h2><span className="task-badge" data-color={item.enabled ? item.error || cooling ? 'amber' : 'green' : undefined}>{item.checking ? '检查中' : !item.enabled ? '已暂停' : cooling ? '站点限流' : item.error ? '需处理' : '已启用'}</span></div>
            <p title={item.url}>{item.url}</p>
          </div>
          <p className="task-meta">{modes[item.mode]} · {intervalLabel} · {checked}
            {item.rules?.recentDays !== undefined && ` · 最近 ${item.rules.recentDays} 天`}
            {item.rules?.orientation && ` · 画面方向 ${orientationLabels[item.rules.orientation]}`}
            {item.lastCheckedAt != null && item.lastScanned != null ? ' · 已扫描 ' + item.lastScanned + ' 项' : ''}
            {reason ? ' · ' + reason : ''}
            {item.lastAdded > 0 ? ' · 新增 ' + item.lastAdded + ' 项' : ''}
            {item.lastReused ? ' · 关联已有 ' + item.lastReused + ' 项' : ''}
            {item.waitingLiveCount ? ` · 等待直播或回放 ${item.waitingLiveCount} 项` : ''}
            {item.lastFiltered ? ' · 排除 ' + item.lastFiltered + ' 项' : ''}
            {item.lastBelowEngagement ? ' · ' + item.lastBelowEngagement + ' 项互动量待达标' : ''}</p>
          {preference && <p className="task-meta">音轨语言 · {preference.languages.join(' → ')} · {preference.fallback === 'required' ? '无匹配时停止下载' : '无匹配时自动选轨'}</p>}
          {item.subtitleSettings && <p className="task-meta">字幕 · {subtitleSettingsLabel(item.subtitleSettings.settings)}</p>}
          {item.destinationPath && <div className="subscription-destination-choice">
            <p className="subscription-destination-path" title={item.destinationPath}>{item.destinationPath}</p>
            <button className="media-link-button" type="button" disabled={busy !== null} onClick={() => void run(item.id, () => api.openSubscriptionFolder(item.id))}><Icon name="folder" tiny />打开文件夹</button>
          </div>}
          <div className="subscription-task-links" role="group" aria-label={item.name + '的下载记录'}>
            <button type="button" className="media-link-button" onClick={() => onOpenTasks(item, 'queue')}>
              查看队列 <span className="count">{counts?.queue ?? 0}</span>
            </button>
            <button type="button" className="media-link-button" disabled={!counts?.attention} onClick={() => onOpenTasks(item, 'attention')}>
              需处理 <span className="count">{counts?.attention ?? 0}</span>
            </button>
            <button type="button" className="media-link-button" onClick={() => onOpenTasks(item, 'history')}>
              查看历史 <span className="count">{counts?.history ?? 0}</span>
            </button>
          </div>
          {item.error && <p className="dialog-error">{item.error}</p>}
          {cooling && <p className="subscription-wait"><Icon name="clock" tiny />最早可检查时间{' '}
            <time dateTime={new Date(until * 1000).toISOString()}>{dateFormat.format(new Date(until * 1000))}</time></p>}
          <div className="subscription-actions">
            <button className="secondary-button" type="button" disabled={busy !== null || item.checking || !item.enabled || cooling} onClick={() => void run(item.id, () => api.checkSubscription(item.id))}><Icon name="retry" />立即检查</button>
            <button className="secondary-button" type="button" aria-haspopup="dialog" disabled={busy !== null || item.checking || cooling}
              onClick={() => setPreview({ kind: 'saved', id: item.id })}><Icon name="list" tiny />预览下次检查</button>
            <button className="secondary-button" type="button" aria-haspopup="dialog" disabled={busy !== null}
              onClick={() => setHistory(item)}><Icon name="history" tiny />检查记录</button>
            {item.rules?.stopAfterKnown != null && <button className="secondary-button" type="button"
              disabled={busy !== null || item.checking || !item.enabled || cooling}
              onClick={() => void run(item.id, () => api.checkSubscription(item.id, true))}>完整扫描</button>}
            <button className="secondary-button" type="button" disabled={busy !== null || item.checking}
              onClick={() => setEditing(item)}>编辑筛选规则</button>
            {item.supportsAudioPreference === true && <button className="secondary-button" type="button" disabled={busy !== null || item.checking}
              onClick={() => setEditingAudio(item)}>编辑音轨语言</button>}
            {item.subtitleSettings && <button className="secondary-button" type="button" disabled={busy !== null || item.checking}
              onClick={() => setEditingSubtitles(item)}>编辑字幕设置</button>}
            {item.destinationPath && <button className="secondary-button" type="button" disabled={busy !== null || item.checking}
              onClick={() => setEditingDestination(item)}>编辑保存位置</button>}
            <button className="secondary-button" type="button" disabled={busy !== null} onClick={() => void run(item.id, () => api.subscriptionAction(item.id, item.enabled ? 'disable' : 'enable'))}>{item.enabled ? '暂停订阅' : '启用订阅'}</button>
            {confirmRemove === item.id ? <>
              <button className="secondary-button" type="button" disabled={busy !== null} onClick={() => void run(item.id, async () => { await api.subscriptionAction(item.id, 'remove'); setConfirmRemove(null) })}>确认移除</button>
              <button className="secondary-button" type="button" onClick={() => setConfirmRemove(null)}>取消</button>
            </> : <button className="secondary-button" type="button" disabled={busy !== null} onClick={() => setConfirmRemove(item.id)}>移除</button>}
          </div>
        </article>
      })}
    </div>
    {preview && <SubscriptionPreview request={preview} canScanFull={previewItem?.rules?.stopAfterKnown != null}
      onClose={() => setPreview(undefined)} onApply={preview.kind === 'draft' ? () => saveSubscription(preview.input) :
        previewItem?.enabled ? forceFull => api.checkSubscription(preview.id, forceFull) : undefined} />}
    {history && <SubscriptionHistory subscription={history} tasks={tasks} onOpenBatch={onOpenBatch} onClose={() => setHistory(undefined)}
      onEdit={() => {
        const item = entries?.find(item => item.id === history.id)
        if (item) { setHistory(undefined); setEditing(item) }
      }} />}
    {editing && <EditSubscriptionRules subscriptionId={editing.id} initial={editing.rules ?? defaultRules} onClose={() => setEditing(null)}
      onSave={async (next, recheckExisting) => {
        await api.updateSubscriptionRules(editing.id, next, recheckExisting)
        setEntries(await api.subscriptions())
      }} />}
    {editingAudio && <EditSubscriptionAudio initial={editingAudio.audioPreference} onClose={() => setEditingAudio(null)}
      onSave={async preference => {
        await api.updateSubscriptionAudioPreference(editingAudio.id, preference)
        setEntries(await api.subscriptions())
      }} />}
    {editingSubtitles?.subtitleSettings && <EditSubscriptionSubtitles view={editingSubtitles.subtitleSettings}
      onClose={() => setEditingSubtitles(null)} onSave={async settings => {
        await api.updateSubscriptionSubtitles(editingSubtitles.id, settings)
        setEntries(await api.subscriptions())
      }} />}
    {editingDestination && <EditSubscriptionDestination initial={editingDestination.destination ?? defaultSubscriptionDestination}
      defaultPath={defaultDestination} onClose={() => setEditingDestination(null)} onSave={async value => {
        await api.updateSubscriptionDestination(editingDestination.id, value)
        setEntries(await api.subscriptions())
      }} />}
  </section>
}

function EditSubscriptionDestination({ initial, defaultPath, onClose, onSave }: {
  initial: SubscriptionDestination
  defaultPath: string
  onClose: () => void
  onSave: (destination: SubscriptionDestination) => Promise<void>
}) {
  const [value, setValue] = useState(initial)
  return <SubscriptionEditDialog title="编辑订阅保存位置" saveLabel="保存位置" onClose={onClose}
    ready={subscriptionDestinationReady(value)} onSave={() => onSave(value)}>
    {saving => <>
      <SubscriptionDestinationFields value={value} defaultPath={defaultPath} disabled={saving} onChange={setValue} />
      <p className="field-hint">用于此来源之后加入队列的任务。</p>
    </>}
  </SubscriptionEditDialog>
}

function EditSubscriptionAudio({ initial, onClose, onSave }: {
  initial?: AudioPreference
  onClose: () => void
  onSave: (preference: AudioPreference | undefined) => Promise<void>
}) {
  const [value, setValue] = useState(() => normalizedAudioPreference(initial))
  return <SubscriptionEditDialog title="编辑订阅音轨语言" saveLabel="保存音轨语言" onClose={onClose} onSave={() => onSave(value)}>
    {saving => <LanguagePreferencePicker value={value} onChange={setValue} disabled={saving} initiallyOpen />}
  </SubscriptionEditDialog>
}

function EditSubscriptionSubtitles({ view, onClose, onSave }: {
  view: SubscriptionSubtitleView
  onClose: () => void
  onSave: (settings: SubscriptionSubtitleSettings) => Promise<void>
}) {
  const [value, setValue] = useState(view.settings)
  return <SubscriptionEditDialog title="编辑订阅字幕" saveLabel="保存字幕设置" onClose={onClose}
    ready={subtitleSettingsReady(value)} onSave={() => onSave(value)}>
    {saving => <>
      <SubscriptionSubtitleFields view={view} settings={value} onChange={setValue} disabled={saving} />
      <p className="field-hint">用于此来源之后加入队列的任务。</p>
    </>}
  </SubscriptionEditDialog>
}

function SubscriptionEditDialog({ title, saveLabel, ready = true, onClose, onSave, children }: {
  title: string
  saveLabel: string
  ready?: boolean
  onClose: () => void
  onSave: () => Promise<void>
  children: (saving: boolean) => ReactNode
}) {
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState('')

  async function save(event: FormEvent) {
    event.preventDefault()
    if (saving || !ready) return
    setSaving(true)
    setError('')
    try {
      await onSave()
      onClose()
    } catch (failure) {
      setError(message(failure))
    } finally {
      setSaving(false)
    }
  }

  return <Modal title={title} className="subscription-preference-dialog" closeDisabled={saving} onClose={onClose}>
    <form className="subscription-rule-edit" onSubmit={save}>
      <div className="subscription-preference-body">
        {children(saving)}
        {error && <p className="dialog-error" role="alert">{error}</p>}
      </div>
      <div className="dialog-actions">
        <button type="button" className="secondary-button" disabled={saving} onClick={onClose}>取消</button>
        <button type="submit" className="primary-button" disabled={saving || !ready}>{saveLabel}</button>
      </div>
    </form>
  </Modal>
}
