import { useEffect, useMemo, useRef, useState } from 'react'
import { api, message } from './api'
import type { PlaybackCompatibility, Task } from './api'
import { PlaybackCompatibilityDialog } from './ConvertHistoryVideo'
import { displaySchedule } from './SchedulePicker'
import { TaskPages } from './TaskPages'
import { missingAttachmentNotice, taskDownloadSpec, taskStatuses } from './task-download-summary'
import { otherDownloads } from './task-origin'
import { Icon, Modal } from './ui'
import './task-outputs.css'

export function TaskDownloadVersions({ task, tasks, disabled, onOpen }: {
  task: Task
  tasks: Task[]
  disabled?: boolean
  onOpen: (id: string) => void
}) {
  const { sources, recoveries, versions } = useMemo(() => {
    const sources = tasks.filter(candidate => task.attachmentRecoverySources?.includes(candidate.id))
    const recoveries = tasks.filter(candidate => candidate.attachmentRecoverySources?.includes(task.id)).reverse()
    const linked = new Set([...sources, ...recoveries].map(candidate => candidate.id))
    const versions = otherDownloads(task, tasks).filter(candidate => !linked.has(candidate.id))
    return { sources, recoveries, versions }
  }, [task, tasks])
  const [open, setOpen] = useState(false)
  return <>
    {!!recoveries.length && <section className="task-download-versions task-recovery-versions">
      <h3>补下载记录</h3>
      <TaskDownloadVersionList versions={recoveries} label="补下载记录" disabled={disabled} onOpen={onOpen} />
    </section>}
    {!!sources.length && <section className="task-download-versions task-recovery-versions">
      <h3>原下载任务</h3>
      <TaskDownloadVersionList versions={sources} label="原下载任务" disabled={disabled} onOpen={onOpen} />
    </section>}
    {!!versions.length && <details className="task-download-versions" onToggle={event => setOpen(event.currentTarget.open)}>
      <summary>同一作品的其他下载 <span>{versions.length}</span></summary>
      {open && <TaskDownloadVersionList versions={versions} disabled={disabled} onOpen={onOpen} />}
    </details>}
  </>
}

export function SavedDownloadVersionsDialog({ title, versions, onOpen, onClose }: {
  title?: string
  versions: Task[]
  onOpen: (id: string) => void
  onClose: () => void
}) {
  return <Modal title="已下载版本" className="task-output-dialog" onClose={onClose}>
    {title && <p className="detail-name">{title}</p>}
    <TaskDownloadVersionList versions={versions} label="已下载版本" onOpen={onOpen} />
  </Modal>
}

function TaskDownloadVersionList({ versions, label = '其他下载', disabled, onOpen }: {
  versions: Task[]
  label?: string
  disabled?: boolean
  onOpen: (id: string) => void
}) {
  const [playing, setPlaying] = useState<string>()
  const [error, setError] = useState('')
  const [compatibility, setCompatibility] = useState<{ id: string; source: PlaybackCompatibility }>()
  const mounted = useRef(false)
  useEffect(() => {
    mounted.current = true
    return () => { mounted.current = false }
  }, [])

  async function play(id: string) {
    setPlaying(id)
    setError('')
    try {
      const result = await api.playCompletedTask(id)
      if (!mounted.current) return
      if (result.kind === 'chooseFile') onOpen(id)
      if (result.kind === 'compatibility') setCompatibility({ id, source: result })
    } catch (failure) {
      if (mounted.current) setError(message(failure))
    } finally {
      if (mounted.current) setPlaying(undefined)
    }
  }

  return <>
    <TaskPages tasks={versions} label={label} listTag="ol" listClassName="task-download-version-list"
      empty={<p className="field-hint" role="status">当前没有匹配的下载记录。</p>}
      renderTask={version => {
        const spec = taskDownloadSpec(version)
        const path = version.outputPath || version.destination
        const saved = version.status === 'done'
        const { options } = version
        const playable = saved && (options.mode === 'video' || options.mode === 'audio' ||
          (options.mode === 'pack' && (options.packVideo || !!version.audioFiles?.length)))
        const time = version.completedAt && saved ? displaySchedule(version.completedAt) : undefined
        return <li className="task-download-version" key={version.id}>
          <div className="output-file-info">
            <strong>{spec}</strong>
            <small>{taskStatuses[version.status].label}{time && ' · ' + time}</small>
            {saved && !!version.missingAttachments?.length &&
              <small className="task-media-warning">{missingAttachmentNotice(version.missingAttachments, version.missingSubtitleTracks)}</small>}
            {path && <small className="task-download-version-path" title={path} dir="auto">{path}</small>}
          </div>
          <div className="output-file-actions">
            {playable && <button type="button" className="media-link-button" disabled={disabled || Boolean(playing)}
              aria-label={'播放 ' + spec} onClick={() => void play(version.id)}>
              <Icon name="play" tiny />{playing === version.id ? '正在打开…' : '播放'}
            </button>}
            <button type="button" className="secondary-button" disabled={disabled || Boolean(playing)}
              aria-label={(saved ? '查看成品 ' : '查看任务 ') + spec} onClick={() => onOpen(version.id)}>
              {saved ? '查看成品' : '查看任务'}
            </button>
          </div>
        </li>
      }} />
    {error && <p className="dialog-error" role="alert">{error}</p>}
    {compatibility && <PlaybackCompatibilityDialog taskId={compatibility.id} source={compatibility.source}
      onClose={() => setCompatibility(undefined)} />}
  </>
}
