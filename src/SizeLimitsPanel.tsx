import { isValidSizeLimits, maxSizeKib } from './size-limits'
import type { SizeLimits, SizeScope } from './size-limits'

type Props = { value?: SizeLimits; onChange: (limits: SizeLimits) => void; disabled: boolean; onlyOutput?: boolean }

export function SizeLimitsPanel({ value = {}, onChange, disabled, onlyOutput }: Props) {
  const scope = onlyOutput ? 'output' : value.scope ?? 'output'
  const bounds = [['minKib', '最小大小（MiB）'], ['maxKib', '最大大小（MiB）']] as const
  const active = value.minKib !== undefined || value.maxKib !== undefined

  return <details className="advanced size-limit-options">
    <summary>大小限制{active ? ' · 已启用' : ''}</summary>
    <fieldset disabled={disabled}>
      <label className="size-scope">限制对象
        <select value={scope} disabled={onlyOutput} onChange={event => onChange({ ...value, scope: event.target.value as SizeScope })}>
          <option value="output">最终成品合计</option>
          <option value="source">源文件传输</option>
        </select>
      </label>
      <div className="fields">
        {bounds.map(([key, label]) => <label key={key}>{label}
          <input type="number" min={1 / 1024} max={maxSizeKib / 1024} step="any" placeholder="不限"
            value={value[key] === undefined || Number.isNaN(value[key]) ? '' : Number((value[key] / 1024).toFixed(3))}
            onChange={event => onChange({ ...value, [key]: event.target.value === ''
              ? (event.target.validity.badInput ? NaN : undefined)
              : Math.round(event.target.valueAsNumber * 1024) })} />
        </label>)}
      </div>
      <p className="field-hint">{scope === 'output'
        ? '下载与处理完成后，按该任务所有成品的实际大小检查。超限时可在队列里选择仍然保存。'
        : '由 yt-dlp 在支持的原生 HTTP 下载中检查已知大小，分开下载的文件分别计算。'}</p>
      {!isValidSizeLimits(value) && <p className="dialog-error" role="alert">请输入有效的大小范围，最小值不能超过最大值。</p>}
    </fieldset>
  </details>
}
