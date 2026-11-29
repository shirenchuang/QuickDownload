import { useRef, useState } from 'react'
import type { ReactNode } from 'react'

export function TaskPages<T>({ tasks, renderTask, empty, label, listClassName = 'task-list', listTag = 'div', pageSize = 50 }: {
  tasks: T[]
  renderTask: (task: T) => ReactNode
  empty: ReactNode
  label?: string
  listClassName?: string
  listTag?: 'div' | 'ol'
  pageSize?: number
}) {
  const [requested, setPage] = useState(1)
  const list = useRef<HTMLDivElement>(null)
  const pages = Math.max(1, Math.ceil(tasks.length / pageSize))
  const page = Math.min(requested, pages)
  if (requested !== page) setPage(page)
  const start = (page - 1) * pageSize
  const List = listTag
  const emptyState = typeof empty === 'string' ? <p className="empty-list">{empty}</p> : empty

  function goToPage(next: number) {
    setPage(next)
    list.current?.scrollIntoView({ block: 'start' })
  }

  return <div ref={list}>
    {pages > 1 && <nav className="task-pagination" aria-label="任务分页">
      <span role="status">第 {start + 1}–{Math.min(start + pageSize, tasks.length)} 项，共 {tasks.length} 项</span>
      <div>
        <button type="button" className="secondary-button" disabled={page <= 1} onClick={() => goToPage(page - 1)}>上一页</button>
        <select aria-label="任务页码" value={page} onChange={event => goToPage(Number(event.target.value))}>
          {Array.from({ length: pages }, (_, index) => <option key={index + 1} value={index + 1}>第 {index + 1} 页</option>)}
        </select>
        <button type="button" className="secondary-button" disabled={page >= pages} onClick={() => goToPage(page + 1)}>下一页</button>
      </div>
    </nav>}
    {listTag === 'ol' && !tasks.length ? emptyState : <List className={listClassName} data-populated={tasks.length > 0}
      role={listTag === 'ol' ? 'list' : label ? 'group' : undefined} aria-label={label}>
      {tasks.length ? tasks.slice(start, start + pageSize).map(renderTask) : emptyState}
    </List>}
  </div>
}
