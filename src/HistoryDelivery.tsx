import { useMemo, useState } from 'react'
import { api, message } from './api'
import type { DeliveryFile, DeliveryPreview, DeliveryProgress, DeliveryReceipt, DeliveryVerification, Task } from './api'
import { BatchMediaSelection } from './BatchMediaSelection'
import { deliveryFileChoices, deliveryFileKey, deliveryFileKeys, findDeliveryGroups } from './delivery-files'
import type { DeliveryFileChoice } from './delivery-files'
import { RelinkOutputs } from './RelinkOutputs'
import { TaskPages } from './TaskPages'
import { historyJobId } from './history-operation'
import { formatSize } from './size-limits'
import { missingAttachmentNotice } from './task-download-summary'
import { Icon, Modal } from './ui'
import './batch-media.css'
import './history-delivery.css'

const kinds: Record<DeliveryFile['kind'], string> = {
  video: '视频', audio: '音频', subtitle: '字幕', cover: '封面', details: '来源资料', replayChat: '回放聊天',
  sourceFragments: '原始分片 ZIP', other: '其他文件',
}
function fileLabel(file: DeliveryFile) {
  if (file.editingSource) return '转换前媒体'
  if (file.sourceTrack) return file.kind === 'audio' ? '原始音轨' : '原始视频轨'
  const kind = file.kind === 'subtitle' && file.name.toLowerCase().endsWith('.txt') ? '文字稿' :
    file.review === 'description' ? '简介' : kinds[file.kind]
  if (file.recoveryTaskId) return '补下载 · ' + kind
  if (file.transcription) return '转写 · ' + kind
  return file.primary ? '主成品 · ' + kind : kind
}

export default function HistoryDelivery({ tasks, batch, onClose }: {
  tasks: Task[]
  batch?: { id: string; title: string; total: number; taskIds?: string[] }
  onClose: () => void
}) {
  const taskLimit = batch ? 1000 : 100
  const filtered = batch?.taskIds !== undefined
  const title = filtered ? '打包筛选成品' : batch ? '打包本批成品' : '导出成品 ZIP'
  const [tasksChecked, setTasksChecked] = useState<ReadonlySet<string>>(() =>
    new Set(batch && tasks.length <= taskLimit ? tasks.map(task => task.id) : []))
  const [filesChecked, setFilesChecked] = useState<ReadonlySet<string>>(new Set())
  const [fileChoice, setFileChoice] = useState<DeliveryFileChoice | 'manual'>('common')
  const [fileQuery, setFileQuery] = useState('')
  const [preview, setPreview] = useState<DeliveryPreview>()
  const [needsRecheck, setNeedsRecheck] = useState(false)
  const [relink, setRelink] = useState<{ ids: string[]; updated: boolean }>()
  const [relinkBusy, setRelinkBusy] = useState(false)
  const [loading, setLoading] = useState(false)
  const [includeLinks, setIncludeLinks] = useState(false)
  const [job, setJob] = useState<string>()
  const [cancelling, setCancelling] = useState(false)
  const [progress, setProgress] = useState<DeliveryProgress>()
  const [receipt, setReceipt] = useState<(DeliveryReceipt & { jobId: string })>()
  const [verifying, setVerifying] = useState(tasks.length === 0)
  const [verification, setVerification] = useState<DeliveryVerification>()
  const [error, setError] = useState('')
  const [saveError, setSaveError] = useState('')
  const [status, setStatus] = useState('')
  const busy = loading || job !== undefined
  const selectedIds = tasks.filter(task => tasksChecked.has(task.id)).map(task => task.id)
  const selectedFiles = preview?.groups.flatMap(group => group.files
    .filter(file => filesChecked.has(deliveryFileKey(group.taskId, file.name, file.recoveryTaskId)))
    .map(({ name, bytes, modifiedAt, recoveryTaskId }) => ({
      taskId: group.taskId, name, bytes, modifiedAt, ...(recoveryTaskId && { recoveryTaskId }),
    }))) ?? []
  const selectedTaskIds = new Set(selectedFiles.map(file => file.taskId))
  const selectedRecoveryCount = selectedFiles.filter(file => file.recoveryTaskId).length
  const selectedWithWarnings = preview?.groups.filter(group => group.skippedFragments && selectedTaskIds.has(group.taskId)) ?? []
  const size = selectedFiles.reduce((total, file) => total + file.bytes, 0)
  const search = fileQuery.trim()
  const visibleGroups = useMemo(() => findDeliveryGroups(preview?.groups ?? [], search), [preview, search])
  const visibleKeys = useMemo(() => deliveryFileKeys(visibleGroups, 'all'), [visibleGroups])
  const outsideSearch = search ? selectedFiles.filter(file =>
    !visibleKeys.has(deliveryFileKey(file.taskId, file.name, file.recoveryTaskId))).length : 0
  const relinkIds = preview?.warnings.flatMap(warning => warning.relink ? [warning.relink.id] : []) ?? []

  function chooseFiles(choice: DeliveryFileChoice) {
    if (!preview) return
    setFileChoice(choice)
    setFilesChecked(deliveryFileKeys(preview.groups, choice))
  }

  function changeFileSelection(keys: readonly string[], checked: boolean) {
    setFileChoice('manual')
    setFilesChecked(previous => {
      const next = new Set(previous)
      for (const key of keys) {
        if (checked) next.add(key)
        else next.delete(key)
      }
      return next
    })
  }

  async function inspect(rechecking = false) {
    if (!selectedIds.length || busy) return
    setLoading(true)
    setNeedsRecheck(rechecking)
    setError('')
    setSaveError('')
    setStatus('')
    try {
      const result = await api.prepareHistoryDelivery(selectedIds, batch?.id)
      setPreview(result)
      if (fileChoice === 'manual') {
        const available = deliveryFileKeys(result.groups, 'all')
        setFilesChecked(previous => new Set([...previous].filter(key => available.has(key))))
        setStatus('已重新核对成品并保留仍可用的勾选。可按需加入新找到的文件。')
      } else {
        setFilesChecked(deliveryFileKeys(result.groups, fileChoice))
        if (rechecking) setStatus('已重新核对成品并按所选内容更新文件。')
      }
      if (!rechecking) setFileQuery('')
      setNeedsRecheck(false)
    } catch (failure) {
      if (rechecking) setSaveError(message(failure))
      else setError(message(failure))
    } finally {
      setLoading(false)
    }
  }

  function closeRelink() {
    if (relinkBusy) return
    setRelink(undefined)
    if (relink?.updated) void inspect(true)
  }

  async function save() {
    if (!selectedFiles.length || busy || needsRecheck) return
    const id = historyJobId()
    setJob(id)
    setError('')
    setSaveError('')
    setStatus('')
    setProgress(undefined)
    try {
      const saved = await api.exportHistoryDelivery(selectedFiles, includeLinks, id, setProgress, batch?.id, batch?.taskIds)
      if (saved) setReceipt({ ...saved, jobId: id })
      else setStatus('已取消导出。')
    } catch (failure) {
      setSaveError(message(failure))
    } finally {
      setJob(undefined)
      setCancelling(false)
    }
  }

  async function cancel() {
    if (!job) return
    setCancelling(true)
    try {
      await api.cancelHistoryOperation(job)
    } catch (failure) {
      setError(message(failure))
      setCancelling(false)
    }
  }

  function showVerification(show: boolean) {
    setVerifying(show)
    setError('')
    setStatus('')
  }

  async function verify(exportedJobId?: string) {
    if (busy) return
    showVerification(true)
    const id = historyJobId()
    setJob(id)
    setProgress(undefined)
    setVerification(undefined)
    try {
      const result = await api.verifyHistoryDelivery(id, exportedJobId, setProgress)
      if (result) setVerification(result)
      else setStatus('已取消校验。')
    } catch (failure) {
      setError(message(failure))
    } finally {
      setJob(undefined)
      setCancelling(false)
    }
  }

  async function reveal() {
    if (!receipt) return
    try {
      await api.revealHistoryVideo(receipt.jobId)
    } catch (failure) {
      setError(message(failure))
    }
  }

  const attachmentCoverage = verification?.attachmentCoverage
  if (verifying) return <Modal key="verify" title="校验成品 ZIP" className="batch-media-dialog history-delivery"
    onClose={onClose} closeDisabled={busy}>
    <div className="batch-media-body">
      {!verification && !job && <p className="field-hint">选择 QuickDownload 导出的 ZIP，直接核对包内文件和清单。</p>}
      {job && <div className="batch-media-progress" role="status">
        <p>{progress ? `已检查 ${progress.completedFiles} / ${progress.totalFiles} 个文件 · ${progress.current}` : '正在准备校验 ZIP…'}</p>
        {progress && <progress value={progress.totalBytes ? progress.copiedBytes : progress.completedFiles}
          max={progress.totalBytes || progress.totalFiles} aria-label="ZIP 校验进度" />}
      </div>}
      {verification && <>
        <div className="delivery-result" data-warning={verification.issueCount > 0} role="status">
          <Icon name={verification.issueCount ? 'alert' : 'check'} />
          <div><strong>{verification.name}</strong><p>{verification.issueCount ? `发现 ${verification.issueCount} 项问题 · ` : '校验通过 · '}
            {verification.files} 个文件{verification.method === 'sha256' ? '与 SHA-256 清单一致' : '通过 ZIP CRC 校验'}</p></div>
        </div>
        {!!verification.sourceWarningFiles && <p className="output-notice" role="status">
          清单标记 {verification.sourceWarningFiles} 个文件来自曾跳过缺失分片的任务。
        </p>}
        {attachmentCoverage && <>
          {attachmentCoverage.recoveredTasks > 0 && <p className="field-hint">
            {attachmentCoverage.recoveredTasks} 项包含补齐附件。
          </p>}
          {attachmentCoverage.unresolvedTasks > 0 && <details className="delivery-group">
            <summary>{attachmentCoverage.unresolvedTasks} 项仍有附件未交付</summary>
            <ul className="delivery-verification-issues" aria-label="未交付的附件">
              {attachmentCoverage.unresolved.map(({ folder, missing }) => <li key={folder}><strong>{folder}</strong><span>{missing}</span></li>)}
            </ul>
            {attachmentCoverage.unresolvedTasks > attachmentCoverage.unresolved.length && <p className="field-hint">
              另有 {attachmentCoverage.unresolvedTasks - attachmentCoverage.unresolved.length} 项，详见包内成品清单。
            </p>}
          </details>}
        </>}
        {verification.issues.length > 0 && <ul className="delivery-verification-issues" aria-label="校验发现的问题">
          {verification.issues.map(issue => <li key={issue.name}><strong>{issue.name}</strong><span>{issue.reason}</span></li>)}
        </ul>}
        {verification.issueCount > verification.issues.length && <p className="field-hint">另有 {verification.issueCount - verification.issues.length} 项问题。</p>}
      </>}
      {status && <p className="field-hint" role="status">{status}</p>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
    </div>
    <div className="dialog-actions">
      {job ? <button className="secondary-button" type="button" data-autofocus disabled={cancelling}
        onClick={() => void cancel()}>{cancelling ? '正在停止…' : '停止校验'}</button> : <>
        <button className="secondary-button" type="button" onClick={tasks.length ? () => showVerification(false) : onClose}>
          {tasks.length ? '返回导出' : '完成'}</button>
        <button className="primary-button" type="button" data-autofocus onClick={() => void verify()}>
          <Icon name="folder" tiny />{verification ? '选择其他 ZIP…' : '选择 ZIP…'}</button>
      </>}
    </div>
  </Modal>

  return <><Modal key="export" title={title} className="batch-media-dialog history-delivery" onClose={onClose} closeDisabled={busy}>
    <div className="batch-media-body">
      {batch && <div className="delivery-batch">
        <strong>{batch.title}</strong>
        <p className="field-hint">{filtered ? '当前筛选中' : ''}已完成 {tasks.length} / {batch.total} 项。批次清单会记录这些任务的状态和打包文件数。</p>
        {tasks.length > taskLimit && <p className="field-hint">每个 ZIP 最多打包 {taskLimit} 项。请选择本次交付的成品。</p>}
      </div>}
      {!receipt && <button className="media-link-button delivery-verify-link" type="button" disabled={busy} onClick={() => showVerification(true)}>
        <Icon name="check" tiny />校验已有 ZIP</button>}
      {!preview && <BatchMediaSelection entries={tasks} checked={tasksChecked} onChange={setTasksChecked}
        itemKey={task => task.id} title={task => task.item.title} detail={task => task.item.source}
        label="要导出成品的历史任务" unit="任务" empty="当前没有可选的下载记录。" limit={taskLimit} busy={busy} />}
      {preview && !receipt && <>
        {preview.warnings.length > 0 && <details className="batch-media-warnings delivery-warnings" open>
          <summary>{preview.warnings.length} 项需要检查</summary>
          <ul>{preview.warnings.map(({ message: warning, relink: target }, index) => <li key={target?.id ?? index}>
            <span>{warning}</span>
            {target && <button type="button" className="media-link-button" aria-haspopup="dialog" disabled={busy}
              aria-label={'重新关联 ' + target.title}
              onClick={() => setRelink({ ids: [target.id], updated: false })}>重新关联</button>}
          </li>)}</ul>
          <div className="delivery-warning-actions">
            {relinkIds.length > 1 && <button type="button" className="secondary-button" aria-haspopup="dialog" disabled={busy}
              onClick={() => setRelink({ ids: relinkIds, updated: false })}>批量关联成品</button>}
            {!needsRecheck && !saveError && <button type="button" className="media-link-button" disabled={busy}
              onClick={() => void inspect(true)}>重新核对成品</button>}
          </div>
        </details>}
        {preview.groups.length > 0 && <div className="batch-media-options delivery-file-controls">
          <label>打包内容
            <select value={fileChoice} disabled={busy} onChange={event => chooseFiles(event.currentTarget.value as DeliveryFileChoice)}>
              {deliveryFileChoices.map(([id, label]) => <option key={id} value={id}>{label}</option>)}
              {fileChoice === 'manual' && <option value="manual" disabled>手动选择</option>}
            </select>
          </label>
          <label>查找文件
            <input type="search" placeholder="文件名或任务标题" value={fileQuery} disabled={busy}
              onChange={event => setFileQuery(event.currentTarget.value)} />
          </label>
        </div>}
        <div className="batch-media-selection delivery-selection" aria-label="导出范围">
          <span role="status">已选 <strong>{selectedFiles.length} 个文件</strong> · {formatSize(size)}
            {selectedRecoveryCount > 0 && <small>含 {selectedRecoveryCount} 个补下载附件</small>}
            {search && <small>找到 {visibleKeys.size} 个文件{outsideSearch > 0 && ` · ${outsideSearch} 个已选文件未显示`}</small>}
          </span>
          {search && <button type="button" className="secondary-button" disabled={busy || !visibleKeys.size}
            onClick={() => { setFileChoice('manual'); setFilesChecked(visibleKeys) }}>只选搜索结果</button>}
          <button type="button" className="media-link-button" disabled={busy || !selectedFiles.length}
            onClick={() => { setFileChoice('manual'); setFilesChecked(new Set()) }}>清空选择</button>
        </div>
        {selectedWithWarnings.length > 0 && <div className="delivery-source-warning">
          <p role="status">{selectedWithWarnings.length} 项所选任务曾跳过缺失分片。打包时会在清单中标记。</p>
          <button type="button" className="media-link-button" disabled={busy}
            onClick={() => changeFileSelection([...deliveryFileKeys(selectedWithWarnings, 'all')], false)}>
            取消勾选这些任务的文件
          </button>
        </div>}
        <TaskPages key={search} tasks={visibleGroups} label="按任务查看成品" listClassName="delivery-groups"
          empty={search ? '没有找到匹配的文件。' : '当前没有可打包的成品。'} renderTask={group => {
            const keys = group.files.map(file => deliveryFileKey(group.taskId, file.name, file.recoveryTaskId))
            const checkedCount = keys.filter(key => filesChecked.has(key)).length
            const allChecked = keys.length === checkedCount
            const groupAction = (allChecked ? '取消勾选' : '勾选') + `这组的 ${keys.length} 个文件`
            return <details className="delivery-group" key={group.taskId} open={Boolean(search) || group === visibleGroups[0]}>
              <summary>
                <strong>{group.title}</strong><span>{checkedCount} / {keys.length}</span>
                {group.skippedFragments && <small className="task-media-warning">已跳过缺失分片</small>}
                {!!group.missingAttachments?.length && <small className="task-media-warning">
                  {missingAttachmentNotice(group.missingAttachments, group.missingSubtitleTracks)}
                </small>}
              </summary>
              {keys.length > 1 && <button type="button" className="media-link-button delivery-group-toggle" disabled={busy}
                aria-label={groupAction + ' · ' + group.title} onClick={() => changeFileSelection(keys, !allChecked)}>{groupAction}</button>}
              <ul className="batch-media-list" aria-label={group.title + '的成品'}>{group.files.map((file, index) => {
                const key = keys[index]
                return <li key={key}><label>
                  <input type="checkbox" checked={filesChecked.has(key)} disabled={busy}
                    onChange={event => changeFileSelection([key], event.currentTarget.checked)} />
                  <span><strong>{file.name}</strong><small>{fileLabel(file)} · {formatSize(file.bytes)}</small></span>
                </label></li>
              })}</ul>
            </details>
          }} />
        {preview.groups.length > 0 && <>
          <p className="field-hint">ZIP 按任务分文件夹，附 CSV 成品清单和 SHA-256 校验清单。</p>
          <label className="checkline"><input type="checkbox" disabled={busy} checked={includeLinks}
            onChange={event => setIncludeLinks(event.currentTarget.checked)} />在清单中写入可分享的来源链接</label>
        </>}
      </>}
      {job && <div className="batch-media-progress" role="status">
        <p>{progress ? progress.completedFiles === progress.totalFiles ? '正在写入成品清单…' :
          `已打包 ${progress.completedFiles} / ${progress.totalFiles} 个文件 · ${progress.current}` : '正在准备保存位置…'}</p>
        {progress && <>
          <progress value={progress.copiedBytes} max={progress.totalBytes} aria-label="成品打包进度" />
          <p>{formatSize(progress.copiedBytes)} / {formatSize(progress.totalBytes)}</p>
        </>}
      </div>}
      {receipt && <div className="delivery-result" role="status">
        <Icon name="check" />
        <div><strong>{receipt.name}</strong><p>已导出 {receipt.files} 个成品文件 · {formatSize(receipt.bytes)}</p>
          {Boolean(receipt.recoveredTasks || receipt.tasksWithUnresolvedAttachments) && <p>
            {[
              receipt.recoveredTasks && `${receipt.recoveredTasks} 项包含补齐附件`,
              receipt.tasksWithUnresolvedAttachments && `${receipt.tasksWithUnresolvedAttachments} 项仍有原缺项`,
            ].filter(Boolean).join(' · ')}
          </p>}
        </div>
      </div>}
      {receipt && <button className="media-link-button delivery-verify-link" type="button" onClick={() => void verify(receipt.jobId)}>
        <Icon name="check" tiny />校验这个 ZIP</button>}
      {status && <p className="field-hint" role="status">{status}</p>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
    </div>
    {saveError && <div className="delivery-save-error">
      <p className="dialog-error" role="alert">{saveError}</p>
      {!needsRecheck && <button type="button" className="media-link-button" disabled={busy}
        onClick={() => void inspect(true)}>重新核对成品</button>}
    </div>}
    <div className="dialog-actions">
      {job ? <button className="secondary-button" type="button" disabled={cancelling} onClick={() => void cancel()}>
        {cancelling ? '正在停止…' : '停止导出'}</button> : receipt ? <>
          <button className="secondary-button" type="button" onClick={onClose}>完成</button>
          <button className="primary-button" type="button" onClick={() => void reveal()}><Icon name="folder" tiny />定位 ZIP</button>
        </> : <>
          <button className="secondary-button" type="button" disabled={busy} onClick={preview ? () => {
            setPreview(undefined)
            setError('')
            setSaveError('')
            setNeedsRecheck(false)
            setStatus('')
          } : onClose}>{preview ? '返回选择任务' : filtered ? '返回批次明细' : batch ? '返回批次结果' : '取消'}</button>
          {needsRecheck ? <button className="primary-button" type="button" disabled={busy} onClick={() => void inspect(true)}>
            {loading ? '正在重新核对…' : '重新核对成品'}</button> : preview ?
          <button className="primary-button" type="button" disabled={busy || !selectedFiles.length} onClick={() => void save()}>
            <Icon name="pack" tiny />{saveError ? '重新保存 ZIP…' : '保存 ZIP…'}</button> : <button className="primary-button" type="button" disabled={busy || !selectedIds.length}
              onClick={() => void inspect()}>{loading ? '正在核对…' : '核对成品'}</button>}
        </>}
    </div>
  </Modal>
    {relink && <Modal title="重新关联成品" className="batch-media-dialog" onClose={closeRelink} closeDisabled={relinkBusy}>
      <div className="batch-media-body">
        <RelinkOutputs ids={relink.ids} single={relink.ids.length === 1} onBusy={setRelinkBusy}
          onComplete={() => setRelink(current => current && { ...current, updated: true })} />
      </div>
      <div className="dialog-actions">
        <button type="button" className={relink.updated ? 'primary-button' : 'secondary-button'} disabled={relinkBusy} onClick={closeRelink}>
          {relink.updated ? '返回导出并重新核对' : '返回导出'}
        </button>
      </div>
    </Modal>}
  </>
}
