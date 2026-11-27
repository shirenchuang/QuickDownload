import { formatSortTargetLabel, hasSortTarget, parseFormatSort, sortDirections, sortFieldInfo, sortFields, writeFormatSort } from './format-sort'
import type { SortRule } from './format-sort'
import { Icon } from './ui'
import './audio-preference.css'

export function FormatSortEditor({ expression, onChange }: {
  expression: string | null
  onChange: (expression: string | null) => void
}) {
  const rules = parseFormatSort(expression)
  if (rules === null) return <p className="expert-note">当前使用自定义表达式，可以直接编辑下方的格式排序。</p>
  const used = new Set(rules.map(rule => rule.field))

  const update = (index: number, change: Partial<SortRule>) => {
    onChange(writeFormatSort(rules.map((rule, position) => position === index ? { ...rule, ...change } : rule)))
  }

  const move = (index: number, offset: -1 | 1) => {
    const next = rules.slice()
    const other = index + offset
    const rule = next[index]
    next[index] = next[other]
    next[other] = rule
    onChange(writeFormatSort(next))
  }

  return <div className="format-sort-editor">
    {rules.length > 0 && <ol aria-label="格式排序条件" className="audio-language-order">
      {rules.map((rule, index) => {
        const info = sortFieldInfo[rule.field]
        const targets = [...new Set<string>([...info.targets, rule.target])]
        return <li className="format-sort-rule" key={rule.field}>
          <span className="audio-language-index" aria-hidden="true">{index + 1}</span>
          <div className="format-sort-rule-fields">
            <span>{info.label}</span>
            <label className="expert-control">
              <select aria-label={info.label + '排序方向'} value={rule.direction} onChange={event => {
                const direction = sortDirections.find(value => value.id === event.currentTarget.value)?.id
                if (direction) update(index, { direction })
              }}>
                {sortDirections.map(direction => <option key={direction.id} value={direction.id}>{direction.label}</option>)}
              </select>
            </label>
            {hasSortTarget(rule.direction) && <label className="expert-control">
              <select aria-label={info.label + '排序目标'} value={rule.target} onChange={event => update(index, { target: event.currentTarget.value })}>
                {targets.map(target => <option key={target} value={target}>{formatSortTargetLabel(rule.field, target)}</option>)}
              </select>
            </label>}
          </div>
          <div className="format-sort-actions">
            <button type="button" className="audio-language-action" aria-label={`上移排序条件 ${info.label}`} disabled={index === 0} onClick={() => move(index, -1)}>↑</button>
            <button type="button" className="audio-language-action" aria-label={`下移排序条件 ${info.label}`} disabled={index === rules.length - 1} onClick={() => move(index, 1)}>↓</button>
            <button type="button" className="audio-language-action" aria-label={`移除排序条件 ${info.label}`}
              onClick={() => onChange(writeFormatSort(rules.filter((_, position) => position !== index)))}><Icon name="x" tiny /></button>
          </div>
        </li>
      })}
    </ol>}
    {used.size < sortFields.length && <label className="expert-control">
      <select aria-label="添加格式排序条件" value="" onChange={event => {
        const field = sortFields.find(candidate => candidate === event.currentTarget.value)
        if (field) onChange(writeFormatSort([...rules, { field, direction: 'higher', target: sortFieldInfo[field].initial }]))
      }}>
        <option value="">添加格式排序条件…</option>
        {sortFields.map(field => <option key={field} value={field} disabled={used.has(field)}>{sortFieldInfo[field].label}</option>)}
      </select>
    </label>}
    {rules.some(rule => hasSortTarget(rule.direction)) && <p className="expert-note">目标值用于排序，来源没有刚好符合的轨道时仍可选取其他轨道。</p>}
  </div>
}
