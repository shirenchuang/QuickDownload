import type { ReactNode } from 'react'
import { TaskPages } from './TaskPages'

export function BatchMediaSelection<T>({ entries, checked, onChange, itemKey, title, detail, label, unit, empty, limit, busy, actions }: {
  entries: T[]
  checked: ReadonlySet<string>
  onChange: (checked: ReadonlySet<string>) => void
  itemKey: (entry: T) => string
  title: (entry: T) => string
  detail: (entry: T) => string
  label: string
  unit: string
  empty: string
  limit: number
  busy: boolean
  actions?: (entry: T) => ReactNode
}) {
  return <>
    <div className="batch-media-selection">
      <span role="status">已选 {checked.size} / {entries.length} 个{unit}</span>
      <button type="button" className="secondary-button" disabled={busy || !entries.length}
        onClick={() => onChange(new Set(entries.slice(0, limit).map(itemKey)))}>
        {entries.length > limit ? `勾选前 ${limit} 个` : '全选当前结果'}
      </button>
      <button type="button" className="media-link-button" disabled={busy || !checked.size}
        onClick={() => onChange(new Set())}>取消勾选</button>
    </div>
    <TaskPages tasks={entries} label={label} listClassName="batch-media-list" empty={empty}
      renderTask={entry => {
        const id = itemKey(entry)
        const selected = checked.has(id)
        const choice = <label key={id}>
          <input type="checkbox" checked={selected} disabled={busy || (!selected && checked.size >= limit)}
            onChange={event => {
              const next = new Set(checked)
              if (event.currentTarget.checked) next.add(id)
              else next.delete(id)
              onChange(next)
            }} />
          <span><strong>{title(entry)}</strong><small>{detail(entry)}</small></span>
        </label>
        return actions ? <div className="batch-media-entry" key={id}>{choice}{actions(entry)}</div> : choice
      }} />
  </>
}

