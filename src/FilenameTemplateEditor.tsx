import { useRef } from 'react'
import { filenameFields, filenameMatchPositions, maxFilenameReplacements, maxFilenameRuleText } from './filename-template'
import type { FilenameReplacement } from './filename-template'
import './filename-template.css'

export function FilenameTemplateEditor({ value, error, onChange }: {
  value?: string | null
  error?: string
  onChange: (value: string) => void
}) {
  const input = useRef<HTMLInputElement>(null)

  function insert(field: string) {
    const original = value ?? ''
    const start = input.current?.selectionStart ?? original.length
    const end = input.current?.selectionEnd ?? original.length
    const token = `{${field}}`
    const next = original.slice(0, start) + token + original.slice(end)
    if (next.length > 240) return
    onChange(next)
    requestAnimationFrame(() => {
      input.current?.focus()
      input.current?.setSelectionRange(start + token.length, start + token.length)
    })
  }

  return <div className="filename-template">
    <label className="expert-control">文件名模板
      <input ref={input} type="text" value={value ?? ''} maxLength={240}
        onChange={event => onChange(event.currentTarget.value)}
        placeholder="{date} - {title}" aria-invalid={Boolean(error)}
        spellCheck={false} autoComplete="off" />
    </label>
    <div className="filename-template-fields" role="group" aria-label="插入文件名字段">
      {filenameFields.map(([field, label]) => <button className="secondary-button" type="button" key={field}
        aria-label={`插入${label}`} title={`{${field}}`} onClick={() => insert(field)}>{label}</button>)}
    </div>
    {error && <p className="filename-template-error" role="alert">{error}</p>}
  </div>
}

export function FilenameCleanupEditor({ rules, error, onChange }: {
  rules: FilenameReplacement[]
  error?: string
  onChange: (rules: FilenameReplacement[]) => void
}) {
  const lastFind = useRef<HTMLInputElement>(null)

  function change(index: number, patch: Partial<FilenameReplacement>) {
    onChange(rules.map((rule, at) => at === index ? { ...rule, ...patch } : rule))
  }

  function move(index: number, destination: number) {
    const next = [...rules]
    next[index] = rules[destination]
    next[destination] = rules[index]
    onChange(next)
  }

  return <div className="filename-template">
    <details className="expert-sponsor filename-cleanup">
      <summary>文件名清理{rules.length > 0 && ` · ${rules.length} 条规则`}</summary>
      <p className="expert-note">按顺序处理文件名主体。「替换为」留空时删除查找文字。</p>
      {rules.map((rule, index) => <fieldset key={index} className="filename-cleanup-rule" aria-label={`第 ${index + 1} 条规则`}>
        <label className="expert-control">查找文字
          <input type="text" ref={index === rules.length - 1 ? lastFind : undefined} value={rule.find}
            maxLength={maxFilenameRuleText * 2} placeholder="如 [课程]" spellCheck={false} autoComplete="off"
            aria-invalid={!rule.find} onChange={event => change(index, { find: event.currentTarget.value })} />
        </label>
        <label className="expert-control">替换为
          <input type="text" value={rule.replacement} maxLength={maxFilenameRuleText * 2} placeholder="留空删除"
            spellCheck={false} autoComplete="off" onChange={event => change(index, { replacement: event.currentTarget.value })} />
        </label>
        <label className="expert-control">匹配位置
          <select value={rule.position ?? 'anywhere'} onChange={event => {
            const position = filenameMatchPositions.find(option => option.id === event.currentTarget.value)
            if (position) change(index, { position: position.id })
          }}>
            {filenameMatchPositions.map(position => <option key={position.id} value={position.id}>{position.label}</option>)}
          </select>
        </label>
        <div className="filename-cleanup-actions">
          {rules.length > 1 && <>
            <button type="button" className="secondary-button" disabled={index === 0} onClick={() => move(index, index - 1)}>上移</button>
            <button type="button" className="secondary-button" disabled={index === rules.length - 1} onClick={() => move(index, index + 1)}>下移</button>
          </>}
          <button type="button" className="secondary-button" onClick={() => onChange(rules.filter((_, at) => at !== index))}>移除</button>
        </div>
      </fieldset>)}
      <button type="button" className="secondary-button filename-cleanup-add" disabled={rules.length >= maxFilenameReplacements} onClick={() => {
        onChange([...rules, { find: '', replacement: '', position: 'anywhere' }])
        requestAnimationFrame(() => lastFind.current?.focus())
      }}>添加规则</button>
    </details>
    {error && <p className="filename-template-error" role="alert">{error}</p>}
  </div>
}
