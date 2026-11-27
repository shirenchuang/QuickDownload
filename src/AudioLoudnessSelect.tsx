import type { LoudnessTarget } from './audio-formats'
import { isLoudnessTarget, loudnessLabels } from './audio-formats'

export function AudioLoudnessSelect({ value, onChange, disabled }: {
  value?: LoudnessTarget
  onChange: (value: LoudnessTarget | undefined) => void
  disabled: boolean
}) {
  return <label>统一响度
    <select aria-label="统一响度" disabled={disabled} value={value ?? ''} onChange={event => {
      const target = event.currentTarget.value
      onChange(isLoudnessTarget(target) ? target : undefined)
    }}>
      <option value="">关闭</option>
      {Object.entries(loudnessLabels).map(([id, label]) => <option key={id} value={id}>{label}</option>)}
    </select>
  </label>
}
