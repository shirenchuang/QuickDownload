import type { Task } from './api'
import { TaskPages } from './TaskPages'
import { Icon, Modal } from './ui'
import './batch-media.css'

export function RestartDownloadDialog({ tasks, working, error, onClose, onConfirm }: {
  tasks: Task[]
  working: boolean
  error: string
  onClose: () => void
  onConfirm: () => void
}) {
  const multiple = tasks.length > 1
  return <Modal title={multiple ? '批量从头下载' : '从头下载'} className="batch-media-dialog" onClose={onClose} closeDisabled={working}>
    <div className="batch-media-body">
      {!multiple && <p className="detail-name">{tasks[0]?.item.title}</p>}
      <p className="detail-text">
        确认后会放弃{multiple ? `这 ${tasks.length} 项任务` : '此任务'}的暂存进度并从头下载。下载方案、保存位置、定时和批次顺序会保留。
      </p>
      {multiple && <TaskPages tasks={tasks} listTag="ol" listClassName="batch-media-list restart-download-list"
        label="将从头下载的任务" empty="暂无任务" renderTask={task => <li key={task.id}>
          <strong>{task.item.title}</strong>
          <small>{task.status === 'paused' ? '已暂停' : '下载失败'}
            {task.progress != null && ` · 上次进度 ${Math.min(100, Math.max(0, Math.round(task.progress)))}%`}</small>
        </li>} />}
      {error && <p className="dialog-error" role="alert">{error}</p>}
    </div>
    <div className="dialog-actions">
      <button type="button" className="secondary-button" data-autofocus disabled={working} onClick={onClose}>取消</button>
      <button type="button" className="primary-button" disabled={working || !tasks.length} onClick={onConfirm}>
        <Icon name="retry" />{working ? '正在重新排队…' : multiple ? `确认从头下载 ${tasks.length} 项` : '确认从头下载'}
      </button>
    </div>
  </Modal>
}
