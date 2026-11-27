import { defaultExtractorRetry, isTransferNumber, transferLimits } from './connection'
import type { ExtractorRetry, RetryDelay } from './connection'
import './retry-delay.css'

function RetrySeconds({ label, seconds, min, onChange }: {
  label: string
  seconds: number
  min: number
  onChange: (seconds: number) => void
}) {
  return <label>{label}
    <input type="number" value={Number.isNaN(seconds) ? '' : seconds} min={min} max={transferLimits.retryDelay}
      step={1} required aria-invalid={!isTransferNumber(seconds, min, transferLimits.retryDelay)}
      onChange={event => onChange(event.currentTarget.valueAsNumber)} />
  </label>
}

export function RetryDelayControls({ scope, value, onChange }: {
  scope: string
  value?: RetryDelay
  onChange: (value?: RetryDelay) => void
}) {
  return <div className="retry-delay">
    <label>{scope}重试间隔
      <select value={value?.mode ?? ''} onChange={event => {
        const choice = event.currentTarget.value
        if (choice === 'fixed') onChange({ mode: 'fixed', seconds: 1 })
        else if (choice === 'linear') onChange({ mode: 'linear', initialSeconds: 1, maxSeconds: 30, stepSeconds: 2 })
        else if (choice === 'exponential') onChange({ mode: 'exponential', initialSeconds: 1, maxSeconds: 30 })
        else onChange()
      }}>
        <option value="">引擎默认</option>
        <option value="fixed">固定等待</option>
        <option value="linear">线性递增</option>
        <option value="exponential">指数退避</option>
      </select>
    </label>
    {value?.mode === 'fixed' && <RetrySeconds label="每次等待（秒）" seconds={value.seconds} min={0}
      onChange={seconds => onChange({ ...value, seconds })} />}
    {value && value.mode !== 'fixed' && <>
      <RetrySeconds label="初始等待（秒）" seconds={value.initialSeconds} min={value.mode === 'linear' ? 0 : 1}
        onChange={initialSeconds => onChange({ ...value, initialSeconds })} />
      {value.mode === 'linear' && <RetrySeconds label="每次增加（秒）" seconds={value.stepSeconds} min={1}
        onChange={stepSeconds => onChange({ ...value, stepSeconds })} />}
      <RetrySeconds label="等待上限（秒）" seconds={value.maxSeconds} min={Number.isNaN(value.initialSeconds) ? 0 : value.initialSeconds}
        onChange={maxSeconds => onChange({ ...value, maxSeconds })} />
    </>}
  </div>
}

export function ExtractorRetryControls({ label, inheritLabel, value, inherited = defaultExtractorRetry, onChange }: {
  label: string
  inheritLabel: string
  value?: ExtractorRetry
  inherited?: ExtractorRetry
  onChange: (value?: ExtractorRetry) => void
}) {
  const inherits = value === undefined
  return <div className="extractor-retry-settings" role="group" aria-label={label}>
    <label>{label}
      <select value={inherits ? 'inherit' : 'custom'}
        onChange={event => onChange(event.currentTarget.value === 'custom' ? { ...inherited } : undefined)}>
        <option value="inherit">{inheritLabel}</option>
        <option value="custom">自定义</option>
      </select>
    </label>
    {value && <div className="extractor-retry-fields">
      <label>解析重试次数
        <input type="number" min={0} max={transferLimits.retries} step={1} required
          value={Number.isNaN(value.count) ? '' : value.count}
          aria-invalid={!isTransferNumber(value.count, 0, transferLimits.retries)}
          onChange={event => onChange({ ...value, count: event.currentTarget.valueAsNumber })} />
      </label>
      {value.count !== 0 && <RetryDelayControls scope="解析" value={value.delay}
        onChange={delay => onChange({ ...value, delay })} />}
      {value.count === 0 && <p>已关闭解析重试。</p>}
    </div>}
  </div>
}
