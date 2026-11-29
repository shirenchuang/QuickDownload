import { useEffect, useState } from 'react'
import { Channel, invoke } from '@tauri-apps/api/core'
import { message } from './api'
import { displaySchedule } from './SchedulePicker'
import { Icon } from './ui'
import './engine-update.css'

type ReleaseChannel = 'stable' | 'nightly'
type EngineInfo = { version: string | null; channel: ReleaseChannel | null; supported: boolean; retryAt?: number | null }
type Release = { version: string; channel: ReleaseChannel; bytes: number; canInstall: boolean; checkedAt: number }
type Progress = { phase: 'downloading' | 'verifying'; downloaded: number; total: number }
const channelName = { stable: '稳定版', nightly: '每日版' }
const mib = (value: number) => `${(value / (1024 * 1024)).toFixed(1)} MiB`
const retryClock = new Intl.DateTimeFormat('zh-CN', {
  month: 'numeric', day: 'numeric', hour: '2-digit', minute: '2-digit', second: '2-digit', hourCycle: 'h23',
})

export function EngineUpdateSettings({ missing = false, onChanged }: { missing?: boolean; onChanged: () => void }) {
  const [info, setInfo] = useState<EngineInfo | null>(null)
  const [selected, setSelected] = useState<ReleaseChannel>('stable')
  const [candidate, setCandidate] = useState<Release | null>(null)
  const [busy, setBusy] = useState<'check' | 'install' | 'restore' | null>(null)
  const [progress, setProgress] = useState<Progress | null>(null)
  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')
  const [retryAt, setRetryAt] = useState<number | null>(null)

  useEffect(() => {
    if (retryAt === null) return
    let timer: ReturnType<typeof setTimeout>
    function clearWhenReady(timestamp: number) {
      const remaining = timestamp * 1000 - Date.now()
      if (remaining <= 0) setRetryAt(null)
      else timer = setTimeout(() => clearWhenReady(timestamp), Math.min(remaining, 2_147_483_647))
    }
    clearWhenReady(retryAt)
    return () => clearTimeout(timer)
  }, [retryAt])

  useEffect(() => {
    let active = true
    void invoke<EngineInfo>('engine_update_info').then(current => {
      if (!active) return
      setInfo(current)
      setRetryAt(current.retryAt ?? null)
      if (current.channel) setSelected(current.channel)
    }).catch(failure => {
      if (active) setError(message(failure))
    })
    return () => { active = false }
  }, [])

  function showError(failure: unknown) {
    if (failure && typeof failure === 'object' && 'message' in failure && typeof failure.message === 'string') {
      if ('retryAt' in failure && typeof failure.retryAt === 'number' && Number.isSafeInteger(failure.retryAt)) {
        setRetryAt(failure.retryAt)
        return
      }
      setError(failure.message)
    } else {
      setError(message(failure))
    }
  }

  async function check() {
    setBusy('check')
    setCandidate(null)
    setNotice('')
    setError('')
    try {
      const release = await invoke<Release>('check_engine_update', { channel: selected })
      if (release.canInstall) setCandidate(release)
      else setNotice(`${displaySchedule(release.checkedAt)} 核对到${channelName[selected]} ${release.version}，当前无需更新。`)
    } catch (failure) {
      showError(failure)
    } finally {
      setBusy(null)
    }
  }

  async function install(release: Release) {
    setBusy('install')
    setProgress(null)
    setNotice('')
    setError('')
    const update = new Channel<Progress>()
    update.onmessage = setProgress
    try {
      const current = await invoke<EngineInfo>('install_engine_update', {
        channel: release.channel, version: release.version, onProgress: update,
      })
      setInfo(current)
      setRetryAt(current.retryAt ?? null)
      setCandidate(null)
      setNotice(`yt-dlp ${current.version ?? release.version} 已可用于新任务。`)
      onChanged()
    } catch (failure) {
      showError(failure)
    } finally {
      setProgress(null)
      setBusy(null)
    }
  }

  async function restore() {
    setBusy('restore')
    setNotice('')
    setError('')
    try {
      const current = await invoke<EngineInfo>('restore_engine')
      setInfo(current)
      setRetryAt(current.retryAt ?? null)
      setCandidate(null)
      setSelected('stable')
      setNotice(`已恢复随附或系统版本${current.version ? ' ' + current.version : ''}。`)
      onChanged()
    } catch (failure) {
      setError(message(failure))
    } finally {
      setBusy(null)
    }
  }

  return <section className="engine-maintenance" aria-labelledby="engine-maintenance-title">
    <div className="engine-maintenance-heading">
      <h3 id="engine-maintenance-title" tabIndex={-1}>yt-dlp 引擎</h3>
      {info && <span className="task-badge" data-color={info.version ? 'green' : 'amber'}>
        {info.version ?? '版本不可用'}{info.channel ? ' · ' + channelName[info.channel] : info.version ? ' · 随附或系统版本' : ''}
      </span>}
    </div>
    {!info && !error && <p className="field-hint" role="status">正在读取当前版本…</p>}
    {info && !info.supported && <p className="field-hint">当前平台使用随附或系统提供的 yt-dlp。</p>}
    {info?.supported && <>
      <p className="field-hint">站点变动时可以先检查引擎更新。切换版本会用于新任务。</p>
      <div className="engine-maintenance-actions">
        <label className="sr-only" htmlFor="engine-channel">引擎发布渠道</label>
        <select id="engine-channel" value={selected} disabled={Boolean(busy)} onChange={event => {
          setSelected(event.target.value as ReleaseChannel)
          setCandidate(null)
          setNotice('')
          setError('')
        }}>
          <option value="stable">稳定版</option>
          <option value="nightly">每日版</option>
        </select>
        <button className="secondary-button" type="button" disabled={Boolean(busy) || retryAt !== null} onClick={() => void check()}>
        <Icon name="retry" />{busy === 'check' ? '检查中…' : missing ? '查找可安装版本' : '检查更新'}
        </button>
        {info.channel && <button className="secondary-button" type="button" disabled={Boolean(busy)} onClick={() => void restore()}>
          {busy === 'restore' ? '恢复中…' : '恢复随附或系统版本'}
        </button>}
      </div>
      {retryAt !== null && <p className="field-hint" role="status">更新源限流中，{retryClock.format(retryAt * 1000)} 后可再次检查。{info.version && '当前引擎可继续下载。'}</p>}
      {candidate && <div className="engine-release">
        <div>
          <span>{channelName[candidate.channel]} {candidate.version} · {mib(candidate.bytes)}</span>
          <p className="field-hint">核对时间 {displaySchedule(candidate.checkedAt)}</p>
        </div>
        <button className="primary-button" type="button" disabled={Boolean(busy)} onClick={() => void install(candidate)}>
          {busy === 'install' ? '正在安装…' : '安装此版本'}
        </button>
      </div>}
      {busy === 'install' && <div className="engine-progress">
        <p className="field-hint" role="status">{progress?.phase === 'verifying' ? '正在校验并试运行引擎…' : progress ? `正在下载 ${mib(progress.downloaded)} / ${mib(progress.total)}` : '正在读取发布信息…'}</p>
        {progress?.phase === 'downloading' && <progress aria-label="引擎下载进度" value={progress.downloaded} max={progress.total} />}
      </div>}
    </>}
    {notice && <p className="field-hint" role="status">{notice}</p>}
    {error && <p className="dialog-error" role="alert">{error}</p>}
  </section>
}
