import { useState } from 'react'
import { Icon } from './ui'
import './folder-organization.css'

const partLabels = {
  source: '网站',
  author: '作者',
  playlist: '合集',
  publicationYear: '发布年份',
  publicationMonth: '发布月份',
  publicationDate: '发布日期',
  named: '固定目录名',
} as const

type PartKind = keyof typeof partLabels
type FolderPart = Exclude<PartKind, 'named'> | { named: string }

const layouts = {
  flat: { label: '统一保存在下载目录', parts: [] },
  source: { label: '按网站归类', parts: ['source'] },
  author: { label: '按作者归类', parts: ['author'] },
  sourceAuthor: { label: '按网站和作者归类', parts: ['source', 'author'] },
  sourcePlaylist: { label: '按网站和合集归类', parts: ['source', 'playlist'] },
  publicationMonth: { label: '按发布月份归类', parts: ['publicationMonth'] },
} satisfies Record<string, { label: string; parts: FolderPart[] }>

type Layout = keyof typeof layouts
export type FolderBy = Layout | { custom: FolderPart[] }

const examples = {
  source: 'YouTube',
  author: '作者名称',
  playlist: '课程合集',
  publicationYear: '2026',
  publicationMonth: '2026-11',
  publicationDate: '2026-11-21',
} satisfies Record<Exclude<PartKind, 'named'>, string>

const maxLevels = 4

function namedFolderError(value: string) {
  const stem = value.split('.')[0].trimEnd()
  const reserved = /^(?:CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|(?:COM|LPT)[1-9¹²³])$/i
  if (value !== value.trim() || value.startsWith('.') || value.endsWith('.') ||
    /[\p{Cc}<>:"/\\|?*]/u.test(value) || reserved.test(stem) || new TextEncoder().encode(value).length > 120) {
    return '请输入有效的单级目录名，最多 120 字节，不含路径或保留字符。'
  }
  return ''
}

export function folderGroupingLabel(value?: FolderBy) {
  if (!value || value === 'flat') return ''
  return typeof value === 'string' ? layouts[value].label : '按自定义目录归类'
}

export function FolderOrganization({ value, onChange, disabled }: {
  value: FolderBy
  onChange: (value: FolderBy) => void
  disabled: boolean
}) {
  const custom = typeof value === 'object'
  const parts = custom ? value.custom : layouts[value].parts
  const [draft, setDraft] = useState<FolderPart[]>(custom ? value.custom : ['source', 'author'])
  const sample = parts.map(part => typeof part === 'string' ? examples[part] : part.named.trim() || '目录名')

  function update(next: FolderPart[]) {
    setDraft(next)
    onChange({ custom: next })
  }

  function setPart(index: number, part: FolderPart) {
    update(parts.map((entry, position) => position === index ? part : entry))
  }

  function movePart(index: number, offset: -1 | 1) {
    const next = [...parts]
    const [part] = next.splice(index, 1)
    next.splice(index + offset, 0, part)
    update(next)
  }

  return <fieldset className="folder-organization" disabled={disabled}>
    <legend>新任务的文件夹归类</legend>
    <select aria-label="新任务的文件夹归类" value={custom ? 'custom' : value} onChange={event => {
      const next = event.currentTarget.value as Layout | 'custom'
      if (next === 'custom') onChange({ custom: draft })
      else onChange(next)
    }}>
      {Object.entries(layouts).map(([key, layout]) => <option value={key} key={key}>{layout.label}</option>)}
      <option value="custom">自定义多级目录</option>
    </select>
    {custom && <>
      <ol className="folder-levels" aria-label="自定义目录层级">
        {parts.map((part, index) => <li key={index}>
          <div className="folder-level-fields">
            <label>第 {index + 1} 级
              <select aria-label={'第 ' + (index + 1) + ' 级目录字段'} value={typeof part === 'string' ? part : 'named'} onChange={event => {
                const kind = event.currentTarget.value as PartKind
                setPart(index, kind === 'named' ? { named: '' } : kind)
              }}>
                {Object.entries(partLabels).map(([key, label]) => <option value={key} key={key}>{label}</option>)}
              </select>
            </label>
            {typeof part === 'object' && <label>目录名
              <input value={part.named} required maxLength={120} spellCheck={false} autoComplete="off"
                ref={node => { node?.setCustomValidity(namedFolderError(part.named)) }}
                aria-invalid={Boolean(namedFolderError(part.named))}
                aria-label={'第 ' + (index + 1) + ' 级固定目录名'}
                placeholder="例如 待剪素材" onChange={event => setPart(index, { named: event.currentTarget.value })} />
            </label>}
          </div>
          <div className="folder-level-actions">
            <button className="icon-button" type="button" aria-label={'上移第 ' + (index + 1) + ' 级'} disabled={index === 0}
              onClick={() => movePart(index, -1)}>↑</button>
            <button className="icon-button" type="button" aria-label={'下移第 ' + (index + 1) + ' 级'} disabled={index === parts.length - 1}
              onClick={() => movePart(index, 1)}>↓</button>
            <button className="icon-button" type="button" aria-label={'移除第 ' + (index + 1) + ' 级'} disabled={parts.length === 1}
              onClick={() => update(parts.filter((_, position) => position !== index))}><Icon name="x" tiny /></button>
          </div>
        </li>)}
      </ol>
      <button className="media-link-button folder-add-level" type="button" onClick={() => update([...parts, { named: '' }])}
        disabled={parts.length >= maxLevels}><Icon name="plus" tiny />添加一级目录</button>
    </>}
    {sample.length > 0 && <>
      <div className="folder-path-example">
        <span>目录示例</span><output>{['下载目录', ...sample].join(' / ')}</output>
      </div>
      <p className="field-hint">实际目录见「预览计划」。缺少来源信息时，会归到「未知月份」或「未归入合集」等目录。</p>
    </>}
  </fieldset>
}
