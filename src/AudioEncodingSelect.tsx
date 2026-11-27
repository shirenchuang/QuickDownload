import { audioFormats, audioQualityLabel, isAudioFormat, supportsAudioQuality } from './audio-formats'
import { Icon } from './ui'

type Encoding = { bitrate: number; audioQuality?: number }

export function AudioEncodingSelect({ format, encoding, onChange, disabled, chevron }: {
  format: string
  encoding: Encoding
  onChange: (value: Encoding) => void
  disabled?: boolean
  chevron?: boolean
}) {
  if (!isAudioFormat(format) || !audioFormats[format].bitrate) return null

  const { bitrate, audioQuality } = encoding
  const supportsQuality = supportsAudioQuality(format)
  const rates = [...new Set([128, 192, 256, 320, bitrate])].sort((a, b) => a - b)
  const bitrateOptions = rates.map(rate => <option key={rate} value={rate}>{rate} kbps</option>)
  const label = supportsQuality ? '音频编码目标' : '比特率'

  return <label>{label}
    <select aria-label={label} disabled={disabled} value={supportsQuality && audioQuality != null ? `q${audioQuality}` : bitrate}
      onChange={event => {
        const choice = event.currentTarget.value
        onChange(choice.startsWith('q') ? { bitrate, audioQuality: Number(choice.slice(1)) } :
          { bitrate: Number(choice), audioQuality: undefined })
      }}>
      {supportsQuality ? <>
        <optgroup label="指定码率">{bitrateOptions}</optgroup>
        <optgroup label="按质量调整码率">
          {Array.from({ length: 11 }, (_, quality) =>
            <option key={quality} value={`q${quality}`}>{audioQualityLabel(quality)}</option>
          )}
        </optgroup>
      </> : bitrateOptions}
    </select>
    {chevron && <Icon name="chevron" tiny />}
  </label>
}
