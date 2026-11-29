import { useState } from 'react'
import type { FormEvent } from 'react'
import { api, message } from './api'
import type { DownloadOptions, PortablePreset, PresetImport, SubtitleChoice } from './api'
import { advancedDefaults, advancedOptionsForTarget, isValidAdvancedOptions } from './advanced'
import type { AdvancedTarget } from './advanced'
import { isValidDownloadTransfer } from './connection'
import { isValidSizeLimits } from './size-limits'
import { isValidSelectionRules, normalizedSelectionRules } from './SelectionRules'
import { clipOptions, clipRanges, validClipOptions } from './clips'
import { normalizeRemoval, validRemovalRanges } from './segment-removal'
import { includesPackAudio, isAudioFormat, isLoudnessTarget, activeAudioLoudness, supportsAudioQuality } from './audio-formats'
import { supportsAudioSourceRetention, supportsVideoSourceRetention } from './source-retention'
import { isValidAudioPreference, normalizedAudioPreference } from './audio-preference'
import { isSubtitleFormat, isValidSourceSubtitleFormats, normalizedSourceSubtitleFormats, subtitleOutputLabel } from './subtitle-formats'
import { isValidSubtitlePreference, normalizedSubtitlePreference } from './subtitle-preference'
import { Icon, Modal } from './ui'
import { isValidVideoCodecPreference, normalizedVideoCodecPreference } from './video-codecs'
import { isValidVideoPicturePreference, normalizedVideoPicturePreference } from './video-picture'
import { isValidLiveLimit } from './live-recording'
import { automaticTranscriptionOutputs } from './transcription'
import { supportsSilentVideoFallback } from './download-content'

export const defaultOptions: DownloadOptions = {
  mode: 'video',
  quality: null,
  container: 'mp4',
  audioFormat: 'mp3',
  bitrate: 192,
  subtitleLanguage: null,
  subtitleFormat: 'srt',
  includeSubtitles: false,
  includeCover: false,
  packVideo: true,
  packSubtitles: true,
  packCover: true,
  packDescription: true,
  start: null,
  end: null,
}

export type DownloadPreset = PortablePreset & { id: string }
type Preset = DownloadPreset

const builtIns: Preset[] = [
  { id: 'mp4-1080', name: '1080p MP4', options: { ...defaultOptions, quality: 1080, qualityBasis: 'shortEdge' } },
  { id: 'mp4-720', name: '720p MP4', options: { ...defaultOptions, quality: 720, qualityBasis: 'shortEdge' } },
  { id: 'editing-mp4', name: '剪辑兼容 MP4', options: { ...defaultOptions, editCompatibleMp4: true } },
  { id: 'editing-mov', name: '剪辑用 ProRes MOV', options: { ...defaultOptions, container: 'mov' } },
  { id: 'mp3-192', name: 'MP3 · 192 kbps', options: { ...defaultOptions, mode: 'audio' } },
  { id: 'aac-192', name: 'AAC · 192 kbps', options: { ...defaultOptions, mode: 'audio', audioFormat: 'aac' } },
  { id: 'alac-lossless', name: 'ALAC 无损音频', options: { ...defaultOptions, mode: 'audio', audioFormat: 'alac' } },
  { id: 'original-video', name: '随来源视频', options: { ...defaultOptions, container: 'original' } },
  { id: 'original-audio', name: '原始音轨', options: { ...defaultOptions, mode: 'audio', audioFormat: 'original' } },
  { id: 'srt', name: subtitleOutputLabel('srt'), options: { ...defaultOptions, mode: 'subs' } },
  { id: 'original-subtitles', name: subtitleOutputLabel('original'), options: { ...defaultOptions, mode: 'subs', subtitleFormat: 'original' } },
  { id: 'cover', name: '仅封面', options: { ...defaultOptions, mode: 'cover' } },
  { id: 'pack', name: '创作素材包', options: { ...defaultOptions, mode: 'pack', quality: 1080, qualityBasis: 'shortEdge' } },
  { id: 'video-wav', name: '视频 + WAV 音轨', options: { ...defaultOptions, mode: 'pack', packAudio: true, audioFormat: 'wav',
    packSubtitles: false, packCover: false, packDescription: false } },
]

const storageKey = 'quickdownload.download-presets.v1'
const defaultKey = 'quickdownload.default-preset.v1'
const MAX_PRESETS = 200
const MAX_NAME = 80

function nameKey(name: string) {
  return name.normalize('NFKC').trim().toLowerCase()
}

export function portableOptions(options: DownloadOptions): DownloadOptions {
  const includesVideo = options.mode === 'video' || (options.mode === 'pack' && options.packVideo)
  const ranges = includesVideo || options.mode === 'audio' ? clipRanges(options) : []
  const clipping = ranges.length > 0
  const target: AdvancedTarget = includesVideo
    ? { kind: 'video', container: options.container, subtitleFormat: options.subtitleFormat, clipping }
    : options.mode === 'audio' ? { kind: 'audio', format: options.audioFormat, clipping } : { kind: 'sidecars', coverOnly: options.mode === 'cover' }
  return {
    ...options,
    qualityBasis: includesVideo && options.qualityBasis === 'shortEdge' ? 'shortEdge' : undefined,
    allowSilentVideo: options.allowSilentVideo === true && supportsSilentVideoFallback(options) ? true : undefined,
    ...clipOptions(ranges, options.fastClip === true),
    removeRanges: includesVideo && options.removeRanges?.length ? normalizeRemoval(options.removeRanges) : undefined,
    hlsSections: undefined,
    audioPreference: normalizedAudioPreference(options.audioPreference),
    videoCodecPreference: includesVideo ? normalizedVideoCodecPreference(options.videoCodecPreference) : undefined,
    videoPicturePreference: includesVideo ? normalizedVideoPicturePreference(options.videoPicturePreference) : undefined,
    subtitleSourceFormats: options.subtitleFormat === 'original' ? normalizedSourceSubtitleFormats(options.subtitleSourceFormats) : undefined,
    subtitlePreference: normalizedSubtitlePreference(options.subtitlePreference),
    advanced: options.advanced ? { ...advancedOptionsForTarget(options.advanced, target), thumbnailChoice: undefined } : undefined,
    packAudio: includesPackAudio(options),
    sizeLimits: options.mode === 'cover' && options.sizeLimits ? { ...options.sizeLimits, scope: 'output' } : options.sizeLimits,
    audioLoudness: activeAudioLoudness(options),
    editCompatibleMp4: target.kind === 'video' && target.container === 'mp4' && options.editCompatibleMp4 === true,
    keepEditingSource: supportsVideoSourceRetention(options, clipping) && options.keepEditingSource === true,
    keepAudioSource: supportsAudioSourceRetention(options, clipping) && options.keepAudioSource === true ? true : undefined,
    keepSourceTracks: includesVideo && !clipping && !options.removeRanges?.length && !options.recordLive &&
      !options.liveLimitSeconds && !options.advanced?.liveFromStart && options.advanced?.waitForVideo == null &&
      !options.advanced?.chapterFilter && options.keepSourceTracks === true ? true : undefined,
    recordLive: !clipping && target.kind !== 'sidecars' && options.recordLive === true,
    liveLimitSeconds: !clipping && target.kind !== 'sidecars' ? options.liveLimitSeconds : undefined,
    afterDownloadTranscription: target.kind !== 'sidecars' ? options.afterDownloadTranscription : undefined,
    selection: normalizedSelectionRules(options.selection),
  }
}

function recipeKey(options: DownloadOptions) {
  const portable = portableOptions(options)
  const tracks = [...(portable.subtitleTracks ?? [])]
    .sort((left, right) => left.id.localeCompare(right.id) || Number(left.automatic) - Number(right.automatic))
  const advanced = { ...advancedDefaults, ...portable.advanced }
  const limits = portable.sizeLimits?.minKib || portable.sizeLimits?.maxKib
    ? { ...portable.sizeLimits, scope: portable.sizeLimits.scope ?? 'output' } : {}
  return JSON.stringify({
    ...portable,
    advanced: { ...advanced, sponsorMark: [...advanced.sponsorMark].sort(), sponsorRemove: [...advanced.sponsorRemove].sort() },
    subtitleTracks: tracks,
    transfer: portable.transfer ?? {},
    sizeLimits: limits,
    transcribeFallback: portable.transcribeFallback === true,
  }, (_, value: unknown) => {
    if (value === null) return undefined
    if (value && typeof value === 'object' && !Array.isArray(value)) {
      return Object.fromEntries(Object.entries(value).sort(([left], [right]) => left.localeCompare(right)))
    }
    return value
  })
}

type Decision = { index: number; preset: Preset; kind: 'added' | 'renamed' | 'duplicate' }

function importPlan(custom: Preset[], incoming: PortablePreset[], selected: ReadonlySet<number>) {
  type Known = { preset: Preset; fingerprint: string }
  const names = new Map<string, Known>()
  const ids = new Map<string, Known>()
  function register(preset: Preset, fingerprint: string) {
    const known = { preset, fingerprint }
    names.set(nameKey(preset.name), known)
    ids.set(preset.id, known)
  }
  for (const preset of [...builtIns, ...custom]) register(preset, recipeKey(preset.options))
  const decisions: Decision[] = []
  for (const [index, entry] of incoming.entries()) {
    if (!selected.has(index)) continue
    const fingerprint = recipeKey(entry.options)
    for (let number = 1; ; number += 1) {
      const suffix = number === 1 ? '' : ` (${number})`
      const name = Array.from(entry.name).slice(0, MAX_NAME - suffix.length).join('') + suffix
      const key = nameKey(name)
      const id = 'custom:' + key
      const occupied = names.get(key) ?? ids.get(id)
      if (occupied) {
        if (occupied.fingerprint !== fingerprint) continue
        decisions.push({ index, preset: occupied.preset, kind: 'duplicate' })
      } else {
        const preset = { id, name, options: entry.options }
        register(preset, fingerprint)
        decisions.push({ index, preset, kind: number === 1 ? 'added' : 'renamed' })
      }
      break
    }
  }
  return decisions
}

function readPresets(): Preset[] {
  try {
    const rows: unknown = JSON.parse(window.localStorage.getItem(storageKey) || '[]')
    if (!Array.isArray(rows)) return []
    return rows.filter((row): row is Preset => {
      if (!row || typeof row !== 'object' ||
        typeof row.id !== 'string' || !row.id.startsWith('custom:') ||
        typeof row.name !== 'string' || !row.name.trim() ||
        !row.options || typeof row.options !== 'object') return false
      const opts = row.options
      if (opts.qualityBasis !== undefined && opts.qualityBasis !== 'height' && opts.qualityBasis !== 'shortEdge') return false
      if (opts.allowSilentVideo !== undefined && typeof opts.allowSilentVideo !== 'boolean') return false
      if (opts.packAudio !== undefined && typeof opts.packAudio !== 'boolean') return false
      if (opts.audioLoudness !== undefined && (!isLoudnessTarget(opts.audioLoudness) || !activeAudioLoudness(opts))) return false
      if (opts.transcribeFallback !== undefined && typeof opts.transcribeFallback !== 'boolean') return false
      if (opts.afterDownloadTranscription !== undefined && (!opts.afterDownloadTranscription ||
        !Object.hasOwn(automaticTranscriptionOutputs, opts.afterDownloadTranscription.output) ||
        typeof opts.afterDownloadTranscription.translateToChinese !== 'boolean' ||
        (opts.afterDownloadTranscription.bilingual !== undefined && typeof opts.afterDownloadTranscription.bilingual !== 'boolean'))) return false
      if (opts.recordLive !== undefined && typeof opts.recordLive !== 'boolean') return false
      if (opts.liveLimitSeconds !== undefined && !isValidLiveLimit(opts.liveLimitSeconds)) return false
      if (opts.editCompatibleMp4 !== undefined && typeof opts.editCompatibleMp4 !== 'boolean') return false
      if (opts.keepEditingSource !== undefined && typeof opts.keepEditingSource !== 'boolean') return false
      if (opts.keepAudioSource !== undefined && typeof opts.keepAudioSource !== 'boolean') return false
      if (opts.keepSourceTracks !== undefined && typeof opts.keepSourceTracks !== 'boolean') return false
      if (!validClipOptions(opts)) return false
      if (!isValidDownloadTransfer(opts.transfer)) return false
      if (!isValidSizeLimits(opts.sizeLimits)) return false
      if (!isValidSelectionRules(opts.selection)) return false
      if (!isValidAudioPreference(opts.audioPreference)) return false
      if (!isValidVideoCodecPreference(opts.videoCodecPreference)) return false
      if (!isValidVideoPicturePreference(opts.videoPicturePreference)) return false
      if (!isValidSourceSubtitleFormats(opts.subtitleSourceFormats)) return false
      if (!isValidSubtitlePreference(opts.subtitlePreference)) return false
      if (!validRemovalRanges(opts.removeRanges)) return false
      if (opts.audioQuality != null && (!supportsAudioQuality(opts.audioFormat) ||
        !Number.isInteger(opts.audioQuality) || opts.audioQuality < 0 || opts.audioQuality > 10)) return false
      if (opts.subtitleTracks !== undefined && (!Array.isArray(opts.subtitleTracks) ||
        opts.subtitleTracks.some((track: Partial<SubtitleChoice> | null) => !track || typeof track.id !== 'string' ||
          !track.id.trim() || track.id === 'live_chat' || typeof track.automatic !== 'boolean'))) return false
      return isValidAdvancedOptions(opts.advanced) && Object.entries(defaultOptions).every(([key, initial]) => {
        const value = opts[key]
        if (initial === null) {
          if (key === 'subtitleLanguage') return value === null || typeof value === 'string'
          if (key === 'start' || key === 'end') return value === null || (Number.isFinite(value) && value >= 0)
          return value === null || (Number.isSafeInteger(value) && value >= 0)
        }
        if (key === 'mode') return ['video', 'audio', 'subs', 'cover', 'pack', 'chat'].includes(value)
        if (key === 'container') return ['mp4', 'mkv', 'webm', 'mov', 'original'].includes(value)
        if (key === 'audioFormat') return isAudioFormat(value)
        if (key === 'subtitleFormat') return isSubtitleFormat(value)
        if (typeof initial === 'number') return Number.isSafeInteger(value)
        return typeof value === typeof initial
      })
    })
  } catch {
    return []
  }
}

export function readAvailablePresets(): DownloadPreset[] {
  return [...builtIns, ...readPresets()]
}

export function readDefaultPresetId() {
  try {
    return window.localStorage.getItem(defaultKey) ?? ''
  } catch {
    return ''
  }
}

export function storeDefaultPresetId(id: string) {
  if (id) window.localStorage.setItem(defaultKey, id)
  else window.localStorage.removeItem(defaultKey)
}

type Props = {
  activeId: string
  presets: DownloadPreset[]
  currentOptions: () => DownloadOptions | null
  saveBlocked?: string | null
  onApply: (id: string, options: DownloadOptions) => void
  onSaved: (id: string) => void
  onReset: () => void
  onPresetsChanged: () => void
}

export function PresetControls({ activeId, presets, currentOptions, saveBlocked, onApply, onSaved, onReset, onPresetsChanged }: Props) {
  const custom = presets.filter(preset => preset.id.startsWith('custom:'))
  const [open, setOpen] = useState(false)
  const [name, setName] = useState('')
  const [error, setError] = useState('')
  const [status, setStatus] = useState('')
  const [working, setWorking] = useState(false)
  const [exportSelection, setExportSelection] = useState<Set<string>>(new Set())
  const [importFile, setImportFile] = useState<PresetImport | null>(null)
  const [importSelection, setImportSelection] = useState<Set<number>>(new Set())
  const selected = custom.filter(preset => exportSelection.has(preset.id))
  const plan = importFile ? importPlan(custom, importFile.presets, importSelection) : []
  const additions = plan.filter(item => item.kind !== 'duplicate')
  const renamed = additions.filter(item => item.kind === 'renamed').length
  const duplicate = plan.length - additions.length
  const importingTooMany = Boolean(importFile && additions.length && custom.length + additions.length > importFile.limit)

  function toggle<T>(selected: Set<T>, entry: T) {
    const next = new Set(selected)
    if (next.has(entry)) next.delete(entry)
    else next.add(entry)
    return next
  }

  function persist(next: Preset[]) {
    try {
      window.localStorage.setItem(storageKey, JSON.stringify(next))
      onPresetsChanged()
      return true
    } catch {
      setError('无法保存到本地，请检查应用存储权限。')
      return false
    }
  }

  function save(event: FormEvent) {
    event.preventDefault()
    event.stopPropagation()
    if (saveBlocked) return
    const value = name.trim()
    if (!value) { setError('请输入方案名称。'); return }
    if (Array.from(value).length > MAX_NAME || /\p{Cc}/u.test(value)) {
      setError(`方案名称须为 1 到 ${MAX_NAME} 个单行字符。`)
      return
    }
    if (custom.length >= MAX_PRESETS) { setError(`最多可保存 ${MAX_PRESETS} 套自定义下载方案。`); return }
    const key = nameKey(value)
    const id = 'custom:' + key
    if (custom.some(preset => preset.id === id || nameKey(preset.name) === key)) { setError('已有同名方案，请换一个名称。'); return }
    const options = currentOptions()
    if (!options) { setError('请先检查当前的下载选项。'); return }
    if (persist([...custom, { id, name: value, options }])) {
      onSaved(id)
      setOpen(false)
    }
  }

  async function pickImport() {
    setWorking(true)
    setError('')
    setStatus('')
    try {
      const file = await api.importDownloadPresets()
      if (!file) return
      setImportSelection(new Set(file.presets.keys()))
      setImportFile(file)
    } catch (failure) {
      setError(message(failure))
    } finally {
      setWorking(false)
    }
  }

  function confirmImport() {
    if (!plan.length || importingTooMany) return
    setError('')
    if (additions.length && !persist([...custom, ...additions.map(item => item.preset)])) return
    setExportSelection(new Set([...custom, ...additions.map(item => item.preset)].map(preset => preset.id)))
    setStatus(`已新增 ${additions.length} 套，其中重命名 ${renamed} 套，跳过 ${duplicate} 套重复方案。`)
    setImportFile(null)
  }

  async function exportSelected() {
    if (!selected.length) return
    setWorking(true)
    setError('')
    setStatus('')
    try {
      const count = await api.exportDownloadPresets(selected.map(preset => ({ name: preset.name, options: portableOptions(preset.options) })))
      if (count !== null) setStatus(`已导出 ${count} 套下载方案。`)
    } catch (failure) {
      setError(message(failure))
    } finally {
      setWorking(false)
    }
  }

  return <>
    <div className="preset-row">
      <label>常用下载方案
        <select aria-label="常用下载方案" value={activeId} onChange={event => {
          const preset = presets.find(entry => entry.id === event.target.value)
          if (preset) onApply(preset.id, preset.options)
        }}>
          <option value="" disabled>选择一套下载设置</option>
          <optgroup label="内置方案">{builtIns.map(preset => <option key={preset.id} value={preset.id}>{preset.name}</option>)}</optgroup>
          {custom.length > 0 && <optgroup label="我的方案">{custom.map(preset => <option key={preset.id} value={preset.id}>{preset.name}</option>)}</optgroup>}
        </select>
      </label>
      <button className="icon-button" type="button" title="管理下载方案" aria-label="管理下载方案" onClick={() => {
        setName('')
        setError('')
        setStatus('')
        setImportFile(null)
        setExportSelection(new Set(custom.map(preset => preset.id)))
        setOpen(true)
      }}><Icon name="settings" /></button>
    </div>
    <p className="download-saved-hint">一键套用画质、格式等设置。也可以保存当前设置，下次直接使用。</p>
    {open && <Modal key={importFile ? 'import' : 'manage'} title={importFile ? '导入下载方案' : '管理下载方案'} onClose={() => { if (!working) setOpen(false) }}>
      {importFile ? <>
        <p className="preset-file-hint">{importFile.fileName}</p>
        <p className="preset-file-hint">同名同配置会跳过，同名不同配置会加编号。</p>
        <label className="checkline preset-select-all">
          <input type="checkbox" data-autofocus checked={importSelection.size === importFile.presets.length} onChange={event => setImportSelection(event.target.checked ? new Set(importFile.presets.keys()) : new Set())} />
          <span>全选导入项 · {importSelection.size}/{importFile.presets.length}</span>
        </label>
        <ul className="preset-list" aria-label="文件中的下载方案">{importFile.presets.map((preset, index) => {
          const decision = plan.find(item => item.index === index)
          const note = decision?.kind === 'renamed' ? `更名为 ${decision.preset.name}` : decision?.kind === 'duplicate' ? '重复，跳过' : ''
          return <li key={index}>
            <label className="checkline">
              <input type="checkbox" checked={importSelection.has(index)} onChange={() => setImportSelection(previous => toggle(previous, index))} />
              <span title={preset.name}>{preset.name}</span>
            </label>
            {note && <span className="preset-file-note" title={note}>{note}</span>}
          </li>
        })}</ul>
        <p className="preset-file-hint" role="status">将新增 {additions.length} 套，其中重命名 {renamed} 套，跳过 {duplicate} 套重复方案。</p>
        {importingTooMany && <p className="dialog-error" role="alert">导入后将超过 {importFile.limit} 套上限，请减少选中的方案。</p>}
      </> : <>
        <form className="preset-save" onSubmit={save}>
          <label className="batch-field">方案名称<input value={name} data-autofocus disabled={working} placeholder="例如 课程视频、封面和字幕" onChange={event => { setName(event.target.value); setError('') }} /></label>
          <button className="primary-button" type="submit" disabled={working || Boolean(saveBlocked)}>保存为下载方案</button>
        </form>
        {saveBlocked && <p className="preset-file-hint" role="status">{saveBlocked}</p>}
        {custom.length > 0 && <>
          <label className="checkline preset-select-all">
            <input type="checkbox" checked={selected.length === custom.length} disabled={working} onChange={event => setExportSelection(event.target.checked ? new Set(custom.map(preset => preset.id)) : new Set())} />
            <span>全选导出项 · {selected.length}/{custom.length}</span>
          </label>
          <ul className="preset-list" aria-label="我的下载方案">{custom.map(preset => (
            <li key={preset.id}>
              <label className="checkline">
                <input type="checkbox" checked={exportSelection.has(preset.id)} disabled={working} onChange={() => setExportSelection(previous => toggle(previous, preset.id))} />
                <span title={preset.name}>{preset.name}</span>
              </label>
              <button className="icon-button" type="button" disabled={working} aria-label={'删除方案 ' + preset.name} title="删除方案" onClick={() => {
                setError('')
                if (persist(custom.filter(entry => entry.id !== preset.id)) && activeId === preset.id) onSaved('')
              }}><Icon name="x" /></button>
            </li>
          ))}</ul>
        </>}
        <div className="preset-file-actions">
          <button className="secondary-button" type="button" disabled={working} onClick={() => void pickImport()}><Icon name="folder" />导入 JSON</button>
          <button className="secondary-button" type="button" disabled={working || selected.length === 0} onClick={() => void exportSelected()}><Icon name="arrow" />导出选中 JSON</button>
        </div>
        {status && <p className="preset-file-hint" role="status">{status}</p>}
      </>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
      <div className="dialog-actions">
        {importFile ? <>
          <button className="secondary-button" type="button" onClick={() => { setImportFile(null); setError('') }}>返回</button>
          <button className="primary-button" type="button" disabled={!plan.length || importingTooMany} onClick={confirmImport}>确认导入</button>
        </> : <button className="secondary-button" type="button" disabled={working} onClick={() => {
          onReset()
          setOpen(false)
        }}><Icon name="retry" />恢复初始选项</button>}
      </div>
    </Modal>}
  </>
}
