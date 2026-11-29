import { useEffect, useRef, useState } from 'react'
import { message } from './api'
import type { ParkedDownloadDraft } from './api'
import { displaySchedule } from './SchedulePicker'
import { TaskPages } from './TaskPages'
import { Icon, Modal } from './ui'

export function ParkedDraftDialog({ drafts, disabled, restoring, restoreError, onRestore, onRemove, onClose }: {
  drafts: ParkedDownloadDraft[]
  disabled: boolean
  restoring: boolean
  restoreError: string
  onRestore: (id: number) => void
  onRemove: (ids: number[]) => Promise<number>
  onClose: () => void
}) {
  const [query, setQuery] = useState('')
  const [managing, setManaging] = useState(false)
  const [selected, setSelected] = useState<ReadonlySet<number>>(() => new Set())
  const [confirmation, setConfirmation] = useState<ParkedDownloadDraft[]>()
  const [removing, setRemoving] = useState(false)
  const [removeError, setRemoveError] = useState('')
  const [notice, setNotice] = useState('')
  const confirmHeading = useRef<HTMLHeadingElement>(null)
  useEffect(() => { if (confirmation) confirmHeading.current?.focus() }, [confirmation])

  const search = query.trim().normalize('NFKC').toLocaleLowerCase()
  const matches = drafts.filter(draft => draft.title.normalize('NFKC').toLocaleLowerCase().includes(search))
  const targets = matches.filter(draft => selected.has(draft.id))
  const allSelected = targets.length > 0 && targets.length === matches.length
  const busy = restoring || removing

  function close() {
    if (confirmation) {
      setConfirmation(undefined)
      setRemoveError('')
    } else onClose()
  }

  async function remove() {
    if (!confirmation?.length || disabled || busy) return
    setRemoving(true)
    setRemoveError('')
    try {
      const count = await onRemove(confirmation.map(draft => draft.id))
      setNotice(count ? `已删除 ${count} 份草稿。` : '所选草稿已移除。')
      setConfirmation(undefined)
      setSelected(new Set())
    } catch (failure) {
      setRemoveError(message(failure))
    } finally {
      setRemoving(false)
    }
  }

  return <Modal title="暂存的下载草稿" closeDisabled={busy} onClose={close}>
    {confirmation ? <>
      <h3 className="parked-draft-confirm" tabIndex={-1} ref={confirmHeading}>永久删除 {confirmation.length} 份暂存草稿？</h3>
      <TaskPages tasks={confirmation} listTag="ol" label="将删除的草稿" listClassName="parked-drafts" empty={null}
        renderTask={draft => <li key={draft.id}><DraftTitle draft={draft} /></li>} />
      {removeError && <p className="dialog-error" role="alert">{removeError}</p>}
      <div className="dialog-actions">
        <button type="button" className="secondary-button" disabled={busy} onClick={close}>取消</button>
        <button type="button" className="primary-button" disabled={disabled || busy}
          onClick={() => void remove()}>{removing ? '正在删除…' : '删除草稿'}</button>
      </div>
    </> : <>
      {drafts.length > 0 && <div className="parked-draft-toolbar">
        <label className="task-search">
          <Icon name="search" tiny />
          <input type="search" aria-label="搜索草稿标题" placeholder="搜索草稿标题" data-autofocus
            disabled={busy} value={query} onChange={event => {
              setQuery(event.currentTarget.value)
              setSelected(new Set())
              setNotice('')
            }} />
        </label>
        <button type="button" className="secondary-button" disabled={busy} onClick={() => {
          setManaging(!managing)
          setSelected(new Set())
          setNotice('')
        }}>{managing ? '完成管理' : '管理草稿'}</button>
      </div>}
      {managing && matches.length > 0 && <div className="parked-draft-toolbar parked-draft-selection">
        <label className="checkline">
          <input type="checkbox" checked={allSelected} disabled={busy}
            ref={element => { if (element) element.indeterminate = targets.length > 0 && !allSelected }}
            onChange={event => setSelected(new Set(event.currentTarget.checked ? matches.map(draft => draft.id) : []))} />
          <span>全选当前结果</span>
        </label>
        <span role="status">已选 {targets.length} 份</span>
      </div>}
      {notice && <p className="detail-text" role="status">{notice}</p>}
      <TaskPages key={search} tasks={matches} listTag="ol" label="暂存草稿" listClassName="parked-drafts"
        empty={drafts.length ? '没有匹配的草稿。' : '暂无暂存草稿。'}
        renderTask={draft => <li key={draft.id}>
          {managing ? <label className="parked-draft-choice">
            <input type="checkbox" checked={selected.has(draft.id)} disabled={busy} aria-label={'勾选 ' + draft.title}
              onChange={event => {
                const checked = event.currentTarget.checked
                setSelected(previous => {
                  const next = new Set(previous)
                  if (checked) next.add(draft.id)
                  else next.delete(draft.id)
                  return next
                })
              }} />
            <DraftTitle draft={draft} />
          </label> : <>
            <DraftTitle draft={draft} />
            <button type="button" className="secondary-button" aria-label={'恢复 ' + draft.title} disabled={disabled || busy}
              onClick={() => onRestore(draft.id)}>{restoring ? '正在切换…' : '恢复'}</button>
          </>}
        </li>} />
      {restoreError && !managing && <p className="dialog-error" role="alert">{restoreError}</p>}
      {managing && drafts.length > 0 && <div className="dialog-actions">
        <button type="button" className="secondary-button" disabled={disabled || busy || !targets.length}
          onClick={() => { setRemoveError(''); setNotice(''); setConfirmation(targets) }}>删除所选草稿</button>
      </div>}
    </>}
  </Modal>
}

function DraftTitle({ draft }: { draft: ParkedDownloadDraft }) {
  const details = [
    draft.items ? `${draft.items} 项待入队` : '',
    draft.failures ? `${draft.failures} 条待重试` : '',
    draft.playlists ? `${draft.playlists} 个合集` : '',
    displaySchedule(draft.parkedAt),
  ].filter(Boolean)
  return <span><strong>{draft.title}</strong><small>{details.join(' · ')}</small></span>
}
