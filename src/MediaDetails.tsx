import { useId, useState } from 'react'
import type { Ref } from 'react'
import type { Chapter, ClipRange, MediaFormat, MediaItem, QualityBasis, SourceTrackDescription } from './api'
import { mediaFormatLimit } from './api'
import { ChapterExport } from './ChapterExport'
import { MAX_CLIP_RANGES } from './clips'
import { formatDuration, Icon, qualityLabel } from './ui'
import { fpsLabel } from './video-picture'
import './media-details.css'

type TrackKind = 'muxed' | 'video' | 'audio' | 'unknown'
type TrackChoice = { selector: string; kind: TrackKind }
type Track = { format: MediaFormat; kind: TrackKind; choice: TrackChoice | null; conflictingId: boolean }
type SelectableTrack = Track & { choice: TrackChoice }
type TrackSelection = { track: SelectableTrack; audio: SelectableTrack[]; automatic: boolean }
export type TrackRecipe = { selector: string; audioMultistreams: boolean; mode: 'video' | 'audio' }

const selectorAliases = new Set([
  '3gp', 'aac', 'aiff', 'alac', 'avi', 'flac', 'flv', 'm4a', 'mhtml', 'mka',
  'mkv', 'mov', 'mp3', 'mp4', 'ogg', 'opus', 'wav', 'webm', 'all', 'mergeall',
])
const selectorAlias = /^(?:best|worst|b|w)(?:video|audio|v|a)?$/
const simpleId = /^[A-Za-z0-9][A-Za-z0-9_-]{0,99}$/
const maxSelectorLength = 240

function absentCodec(codec: string | null) {
  return codec?.trim().toLowerCase() === 'none'
}

function validCodec(codec: string | null) {
  return absentCodec(codec) ? null : codec?.trim() || null
}

function inspectTrack(format: MediaFormat, conflictingId: boolean): Track {
  const noVideo = absentCodec(format.videoCodec)
  const hasVideo = !noVideo && Boolean(validCodec(format.videoCodec) || format.width || format.height)
  const hasAudio = Boolean(validCodec(format.audioCodec)) || (noVideo && !absentCodec(format.audioCodec) &&
    (format.protocol === 'm3u8' || format.protocol === 'm3u8_native'))
  const kind: TrackKind = hasVideo && hasAudio ? 'muxed' :
    hasVideo && absentCodec(format.audioCodec) ? 'video' : noVideo && hasAudio ? 'audio' : 'unknown'
  // Extension and quality aliases must be filtered by format_id to select the displayed track.
  const selector = selectorAliases.has(format.id) || selectorAlias.test(format.id)
    ? 'b*[format_id=' + format.id + ']'
    : format.id
  const choice = !conflictingId && simpleId.test(format.id) && (hasVideo || kind === 'audio') ? { selector, kind } : null
  return { format, kind, choice, conflictingId }
}

function uniqueTracks(formats: MediaFormat[]) {
  const entries = new Map<string, { format: MediaFormat; signature: string; conflictingId: boolean }>()
  for (const format of formats) {
    const signature = JSON.stringify(format, Object.keys(format).sort())
    const previous = entries.get(format.id)
    if (previous) previous.conflictingId ||= previous.signature !== signature
    else entries.set(format.id, { format, signature, conflictingId: false })
  }
  return [...entries.values()].sort((left, right) => (right.format.height ?? 0) - (left.format.height ?? 0))
    .map(({ format, conflictingId }) => inspectTrack(format, conflictingId))
}

export type RestoredTrackRecipe = Pick<TrackRecipe, 'selector' | 'audioMultistreams'> & {
  videoMultistreams: boolean
  silent: boolean
}

export function matchRecordedSourceTracks(item: MediaItem, saved: SourceTrackDescription[], mode: 'video' | 'audio'): RestoredTrackRecipe {
  const current = new Map(uniqueTracks(item.formats ?? []).map(track => [track.format.id, track]))
  if (!saved.length || new Set(saved.map(track => track.id)).size !== saved.length) {
    throw new Error('保存的选轨记录不完整或包含重复格式 ID。')
  }
  const equalLabel = (expected: string | undefined, current: string | null | undefined) =>
    expected === undefined || expected.trim().replaceAll('_', '-').toLowerCase() === current?.trim().replaceAll('_', '-').toLowerCase()
  const choices = saved.map(record => {
    const track = current.get(record.id)
    if (!track || track.conflictingId || !track.choice || record.kind === 'unknown' || track.kind !== record.kind) {
      throw new Error(`当前来源无法核对原格式 ${record.id}。可返回成品清单，另存时重新选轨。`)
    }
    const format = track.format
    if ((record.width !== undefined && record.width !== format.width) || (record.height !== undefined && record.height !== format.height) ||
      (record.fps !== undefined && (format.fps == null || Math.abs(record.fps - format.fps) > 0.01)) ||
      (record.audioChannels !== undefined && record.audioChannels !== format.audioChannels) ||
      !equalLabel(record.videoCodec, format.videoCodec) || !equalLabel(record.audioCodec, format.audioCodec) ||
      !equalLabel(record.language, format.language) || !equalLabel(record.dynamicRange, format.dynamicRange)) {
      throw new Error(`当前来源的格式 ${record.id} 与保存的规格不同。可返回成品清单，另存时重新选轨。`)
    }
    return track.choice
  })
  const videoCount = choices.filter(choice => choice.kind === 'video' || choice.kind === 'muxed').length
  const audioCount = choices.filter(choice => choice.kind === 'audio' || choice.kind === 'muxed').length
  const selector = choices.map(choice => choice.selector).join('+')
  if (selector.length > maxSelectorLength || (mode === 'audio' ? choices.length !== 1 || audioCount !== 1 : videoCount === 0)) {
    throw new Error('原选轨组合与当前任务的下载方式不兼容。可返回成品清单，另存时重新选轨。')
  }
  return { selector, audioMultistreams: audioCount > 1, videoMultistreams: videoCount > 1, silent: audioCount === 0 }
}

export function videoDownloadSummary(item: MediaItem, { quality, qualityBasis, selector, multistreams = false }: {
  quality: number | null
  qualityBasis?: QualityBasis
  selector?: string | null
  multistreams?: boolean
}): {
  sound: string
  resolution?: string
  warning?: boolean
  silent?: boolean
  audioOnly?: boolean
  higherSoundQuality?: number
  unavailableQuality?: boolean
} {
  const formats = item.formats ?? []
  const tracks = uniqueTracks(formats)
  if (selector) {
    const selected = readTrackSelection(tracks, selector, multistreams)
    if (!selected) return { sound: '已指定下载格式，可预览确认画面和声音' }
    const silent = selected.track.kind === 'video' && !selected.automatic && !selected.audio.length
    return {
      sound: selectedTrackMessage(selected),
      resolution: trackResolution(selected.track.format),
      warning: silent,
      silent,
    }
  }
  // The probe lists at most 140 tracks. At that limit, smaller formats or audio may have been omitted.
  const complete = !item.isFlat && formats.length > 0 && formats.length < mediaFormatLimit &&
    tracks.every(track => track.kind !== 'unknown' && !track.conflictingId)
  const hasAudio = tracks.some(track => track.kind === 'audio')
  const shortEdge = qualityBasis === 'shortEdge'
  const video = tracks.filter(track => track.kind !== 'audio').map(track => {
    const { width, height } = track.format
    const sides = [width, height].filter((side): side is number => side !== null && side > 0)
    const pixels = shortEdge ? sides.length ? Math.min(...sides) : null : height
    return { ...track, pixels }
  })
  const eligible = video.filter(track => quality === null || (track.pixels === null ? !shortEdge : track.pixels <= quality))
  if (complete && shortEdge && quality !== null && video.length && !eligible.length) {
    return { sound: '自动保留可用声音', unavailableQuality: true }
  }
  const hasSplitVideo = eligible.some(track => track.kind === 'video')
  const muxed = eligible.filter(track => track.kind === 'muxed')
  if (hasSplitVideo && hasAudio) {
    return { sound: muxed.length ? '保留声音，分轨时自动合并' : '带声音，音视频自动合并' }
  }
  if (muxed.length) {
    if (complete && !hasAudio && eligible.every(track => track.pixels)) {
      const highestSound = Math.max(...muxed.map(track => track.pixels ?? 0))
      if (eligible.some(track => (track.pixels ?? 0) > highestSound)) {
        return { sound: `最高有声画质为 ${qualityLabel(highestSound, shortEdge ? undefined : item)}` }
      }
    }
    return { sound: '视频带声音' }
  }
  if (complete && !hasAudio && hasSplitVideo) {
    const otherSound = video.flatMap(track => track.kind === 'muxed' && track.pixels ? [track.pixels] : [])
    if (otherSound.length) {
      return { sound: '当前画质只有画面。', warning: true, higherSoundQuality: Math.min(...otherSound) }
    }
    if (video.every(track => track.kind === 'video')) {
      return { sound: '来源只有无声视频', warning: true, silent: true }
    }
    return { sound: '当前画质未找到有声格式，可用下载计划核对。', warning: true }
  }
  if (complete && !item.heights.length && eligible.length === 0 && tracks.every(track => track.kind === 'audio')) {
    return { sound: '来源仅有音频', warning: true, audioOnly: true }
  }
  return { sound: '自动保留可用声音' }
}

function isSelectableAudio(track: Track): track is SelectableTrack {
  return track.kind === 'audio' && track.choice !== null
}

function canChooseAudio(kind: TrackKind) {
  return kind === 'muxed' || kind === 'video'
}

function trackRecipe(choice: TrackChoice, combineAudio: boolean, audio: SelectableTrack[] = []): TrackRecipe {
  const companions = audio.length ? audio.map(track => track.choice.selector) : choice.kind === 'video' && combineAudio ? ['ba'] : []
  return {
    selector: [choice.selector, ...companions].join('+'),
    audioMultistreams: audio.length > (choice.kind === 'muxed' ? 0 : 1),
    mode: choice.kind === 'audio' ? 'audio' : 'video',
  }
}

function readTrackSelection(tracks: Track[], selector: string | null, multistreams: boolean): TrackSelection | null {
  if (!selector || selector.length > maxSelectorLength) return null
  const [head, ...tail] = selector.split('+')
  const track = tracks.find((entry): entry is SelectableTrack => entry.choice?.selector === head)
  if (!track || new Set(tail).size !== tail.length) return null
  const automatic = track.kind === 'video' && tail.length === 1 && tail[0] === 'ba'
  const audio = automatic ? [] : tail.flatMap(id => {
    const match = tracks.find((entry): entry is SelectableTrack => isSelectableAudio(entry) && entry.choice.selector === id)
    return match ? [match] : []
  })
  if (tail.length && !automatic && (!canChooseAudio(track.kind) || audio.length !== tail.length)) return null
  const recipe = trackRecipe(track.choice, automatic, audio)
  return recipe.audioMultistreams === multistreams && recipe.selector === selector ? { track, audio, automatic } : null
}

function selectedTrackMessage(selection: TrackSelection) {
  const { track, audio, automatic } = selection
  if (audio.length) return track.kind === 'muxed' ? `${audio.length + 1} 条音轨，含视频原声` : `合并 ${audio.length} 条指定音轨`
  switch (track.kind) {
    case 'muxed': return '该格式自带声音'
    case 'video': return automatic ? '自动合并音频，保存一个带声音的视频。' : '无声视频，只保存画面。'
    case 'audio': return '仅音频'
    case 'unknown': return '音频未知'
  }
}

function trackResolution(format: MediaFormat) {
  if (format.width && format.height) return format.width + '×' + format.height
  return format.height ? format.height + 'p' : undefined
}

function trackFormatLabel(format: MediaFormat) {
  return [trackResolution(format), format.extension.toUpperCase()].filter(Boolean).join(' · ') || format.id
}

function audioMetadata(format: MediaFormat) {
  return [format.language, format.audioBitrate && `${format.audioBitrate} kbps`,
    format.audioChannels && `${format.audioChannels} 声道`, validCodec(format.audioCodec) ?? '编码未知'].filter(Boolean).join(' · ')
}

function sizeLabel(size: number | null, approximate: boolean) {
  if (!size || size < 0) return '—'
  const unit = size >= 1e9 ? ['GB', 1e9] as const : size >= 1e6 ? ['MB', 1e6] as const :
    size >= 1e3 ? ['KB', 1e3] as const : ['B', 1] as const
  return (approximate ? '≈' : '') + (size / unit[1]).toLocaleString('zh-CN', { maximumFractionDigits: 1 }) + ' ' + unit[0]
}

export function formatClipTime(seconds: number) {
  const milliseconds = Math.round(seconds * 1000)
  const remainder = milliseconds % 1000
  return formatDuration(Math.floor(milliseconds / 1000)) +
    (remainder ? '.' + String(remainder).padStart(3, '0').replace(/0+$/, '') : '')
}

const liveLabels: Record<string, string> = {
  is_live: '直播中',
  is_upcoming: '即将开播',
  post_live: '直播处理中',
  was_live: '直播回放',
}

export function LiveBadge({ status }: { status?: string | null }) {
  if (!status || !Object.prototype.hasOwnProperty.call(liveLabels, status)) return null
  return <span className="live-badge" data-live={status === 'is_live'}><span aria-hidden="true" />{liveLabels[status]}</span>
}

type Props = {
  item: MediaItem
  activeSelector: string | null
  activeMultistreams: boolean
  activeMode: 'video' | 'audio' | 'sidecars'
  embedMetadata: boolean
  onEmbedMetadata: (value: boolean) => void
  combineAudio: boolean
  mergeAudioControl?: Ref<HTMLInputElement>
  onCombineAudio: (value: boolean, recipe?: TrackRecipe) => void
  onAutomaticTracks: () => void
  onTrack: (recipe: TrackRecipe) => void
  onChapter: (start: number, end: number) => void
  selectedClips?: ClipRange[]
  onManual: () => void
}

export function MediaDetails({
  item, activeSelector, activeMultistreams, activeMode, embedMetadata, onEmbedMetadata,
  combineAudio, mergeAudioControl, onCombineAudio, onAutomaticTracks, onTrack, onChapter, onManual, selectedClips = [],
}: Props) {
  const audioHelp = useId()
  const [trackTab, setTrackTab] = useState<{ mode: Props['activeMode']; audio: boolean }>()
  const formats = item.formats ?? []
  const chapters = item.chapters ?? []
  const tracks = uniqueTracks(formats)
  const parsedSelection = readTrackSelection(tracks, activeSelector, activeMultistreams)
  const selection = parsedSelection && activeMode === (parsedSelection.track.kind === 'audio' ? 'audio' : 'video') ? parsedSelection : null
  const audioTracks = tracks.filter(track => track.kind === 'audio')
  const videoTracks = tracks.filter(track => track.kind !== 'audio')
  const selectableAudio = audioTracks.filter(isSelectableAudio)
  const audioOnly = audioTracks.length > 0 && (videoTracks.length === 0 ||
    (trackTab?.mode === activeMode ? trackTab.audio : activeMode === 'audio'))
  const visibleTracks = audioOnly ? audioTracks : videoTracks
  const splitVideo = videoTracks.some(track => track.kind === 'video' && track.choice)
  const canMergeAudio = audioTracks.length > 0
  const selectedSplit = selection?.track.kind === 'video' ? selection : null
  const mergeAudio = canMergeAudio && (selectedSplit && !selectedSplit.audio.length ? selectedSplit.automatic : combineAudio)
  const autoMerge = canMergeAudio && videoTracks.some(track => track.kind === 'video')
  const hasMuxedVideo = videoTracks.some(track => track.kind === 'muxed')
  const autoVideoHasAudio = autoMerge || hasMuxedVideo
  const onlySilent = videoTracks.length > 0 && videoTracks.every(track => track.kind === 'video') && !canMergeAudio
  const onlyAudio = videoTracks.length === 0 && audioTracks.length > 0
  const silent = selectedSplit ? !selectedSplit.automatic && !selectedSplit.audio.length : !activeSelector && activeMode === 'video' && onlySilent
  const selectionStatus = selection ? selectedTrackMessage(selection) :
    activeSelector ? '用「预览计划」确认输出内容。' : activeMode === 'sidecars' ? '按设置导出字幕等附属文件。' :
      activeMode === 'audio' ? '自动选择音轨。' : autoMerge ? '按所选画质下载，遇到分轨会自动合并为一个文件。' :
        hasMuxedVideo ? '按所选画质下载，保留原声。' : onlySilent ? '可展开列表手动选择无声视频。' :
          onlyAudio ? '可展开列表选择音轨，或切换到音频下载。' : '来源未标明声音，下载前可预览计划。'
  const trackHeading = selection
    ? trackFormatLabel(selection.track.format)
    : activeSelector ? '高级格式选择'
      : activeMode === 'sidecars' ? '附属文件' : activeMode === 'audio' ? '仅下载音频'
        : autoVideoHasAudio ? '视频带声音（推荐）' : onlySilent ? '来源只有无声视频' :
          onlyAudio ? '来源仅提供音频' : '自动选择视频'
  const showMergeControl = !audioOnly && activeMode !== 'sidecars' && splitVideo && canMergeAudio && !selection?.audio.length
  return <div className="media-details">
    {tracks.length > 0 && <div className="format-picker">
      <details className="media-detail">
        <summary>
          <span><Icon name="list" tiny />手动选视频或音轨 <small>{tracks.length}</small></span>
          <Icon name="chevron" tiny />
        </summary>
        <div className="format-result" data-silent={silent}>
          <div className="format-result-content">
            <Icon name={silent ? 'alert' : activeMode === 'sidecars' ? 'list' : activeMode === 'audio' || onlyAudio || (!activeSelector && autoVideoHasAudio) ? 'audio' : 'video'} />
            <div role="status"><strong>{trackHeading}</strong><p>{selectionStatus}</p></div>
            {activeSelector && <button className="track-action" type="button" onClick={onAutomaticTracks}>恢复自动选择</button>}
          </div>
          {showMergeControl && <div className="track-control-row">
            <label className="checkline"><input type="checkbox" checked={mergeAudio} aria-describedby={audioHelp}
              ref={selectedSplit && !mergeAudio ? mergeAudioControl : undefined}
              onChange={event => {
                const combine = event.currentTarget.checked
                onCombineAudio(combine, selectedSplit ? trackRecipe(selectedSplit.track.choice, combine) : undefined)
              }} /><span>自动配上声音</span></label>
            <p id={audioHelp}>{mergeAudio ? '选到无声画面时会补上音频，保存为一个视频。' : '选到无声画面时只保存画面。'}</p>
          </div>}
        </div>
        {videoTracks.length > 0 && audioTracks.length > 0 && <div className="track-controls">
          <div className="track-tabs" role="group" aria-label="按轨道类型查看">
            <button className="track-action" type="button" aria-pressed={!audioOnly} onClick={() => setTrackTab({ mode: activeMode, audio: false })}>视频 <small>{videoTracks.length}</small></button>
            <button className="track-action" type="button" aria-pressed={audioOnly} onClick={() => setTrackTab({ mode: activeMode, audio: true })}>音频 <small>{audioTracks.length}</small></button>
          </div>
        </div>}
        <div className="media-detail-list">
          <table className="track-table" aria-label="可用格式与轨道">
            <thead><tr><th scope="col">下载结果</th><th scope="col">该轨大小</th><th scope="col"><span className="sr-only">选择</span></th></tr></thead>
            <tbody>{visibleTracks.map(track => {
              const { format, kind, choice, conflictingId } = track
              const active = track === selection?.track
              const explicitAudio = active && kind === 'video' && Boolean(selection?.audio.length)
              const automaticAudio = active && selectedSplit ? selectedSplit.automatic : mergeAudio
              const output = kind === 'muxed' ? '自带声音' : kind === 'audio' ? '仅音频' : kind === 'unknown' ? '声音未知' :
                explicitAudio ? '带声音 · 指定音轨' : automaticAudio ? '带声音 · 自动合并' : '无声 · 仅画面'
              const outputLabel = `${audioHelp}-track-${format.id}`
              const title = trackFormatLabel(format)
              const chips = [format.dynamicRange, fpsLabel(format.fps), format.id, validCodec(format.videoCodec),
                kind === 'audio' || kind === 'muxed' ? audioMetadata(format) : format.language, format.formatNote, format.protocol].filter(Boolean)
              return <tr key={format.id} data-active={active}>
                <td><span className="track-title"><span className="track-spec" title={title}>{title}</span>
                  <span id={choice ? outputLabel : undefined} className="track-badge" data-kind={kind}
                    data-with-audio={kind === 'muxed' || explicitAudio || (kind === 'video' && automaticAudio)}>{output}</span></span>
                  <small title={chips.join(' · ')}>{chips.join(' · ')}</small></td>
                <td className="track-size">{sizeLabel(format.size, format.approximate)}</td>
                <td><button className="track-action" type="button" aria-label={'选用轨道 ' + format.id} aria-pressed={active} disabled={!choice}
                  aria-describedby={choice ? outputLabel : undefined}
                  title={choice ? kind === 'audio' ? '单独导出这条音频轨' : '选用这个轨道'
                    : conflictingId ? '来源对不同轨道使用了相同格式 ID' : '此轨道需要手动填写格式选择式'}
                  onClick={() => {
                    if (!choice || active) return
                    setTrackTab(undefined)
                    onTrack(trackRecipe(choice, mergeAudio))
                  }}>
                  {active ? '已选' : kind === 'audio' ? '选音频' : '选用'}
                </button></td>
              </tr>
            })}</tbody>
          </table>
        </div>
        {selection && canChooseAudio(selection.track.kind) && selectableAudio.length > 0 &&
          <ExplicitAudioPicker selection={selection} available={selectableAudio} combineAudio={combineAudio && canMergeAudio} onTrack={onTrack}
            embedMetadata={embedMetadata} onEmbedMetadata={onEmbedMetadata} />}
        <div className="track-footer">
          <div className="track-links">
            <button className="media-link-button" type="button" onClick={onManual}>高级格式选择式 <Icon name="arrow" tiny /></button>
          </div>
        </div>
      </details>
    </div>}
    {chapters.length > 0 && <details className="media-detail">
      <summary><span><Icon name="list" tiny />来源章节 <small>{chapters.length}</small></span><Icon name="chevron" tiny /></summary>
      <ol className="chapter-list media-detail-list">
        {chapters.map((chapter, index) => <ChapterRow key={chapter.start + ':' + index} chapter={chapter}
          end={chapter.end ?? chapters[index + 1]?.start ?? item.duration} selectedClips={selectedClips} onChoose={onChapter} />)}
      </ol>
      <ChapterExport chapters={chapters} duration={item.duration} name={item.title} source="online" />
    </details>}
  </div>
}

function ExplicitAudioPicker({ selection, available, combineAudio, onTrack, embedMetadata, onEmbedMetadata }: {
  selection: TrackSelection
  available: SelectableTrack[]
  combineAudio: boolean
  onTrack: Props['onTrack']
  embedMetadata: boolean
  onEmbedMetadata: Props['onEmbedMetadata']
}) {
  const audioLabelId = useId()
  const { track: video, audio, automatic } = selection
  const hasSourceAudio = video.kind === 'muxed'
  const selectedIds = new Set(audio.map(track => track.format.id))
  const atLimit = available.some(track => !selectedIds.has(track.format.id) &&
    trackRecipe(video.choice, combineAudio, [...audio, track]).selector.length > maxSelectorLength)

  function setAudio(next: SelectableTrack[]) {
    const recipe = trackRecipe(video.choice, combineAudio, next)
    if (recipe.selector.length <= maxSelectorLength) onTrack(recipe)
  }

  function moveAudio(index: number, direction: -1 | 1) {
    const next = [...audio]
    const [moved] = next.splice(index, 1)
    next.splice(index + direction, 0, moved)
    setAudio(next)
  }

  return <details className="explicit-audio">
    <summary><span><Icon name="audio" tiny />指定音轨</span>
      <span className="explicit-audio-state">{audio.length ? `${audio.length} 条已选` : hasSourceAudio ? '保留原声' : automatic ? '自动合并音频' : '无声'}
        <Icon name="chevron" tiny /></span></summary>
    <div className="explicit-audio-body">
      <p>{hasSourceAudio ? '原声为首条，其他音轨按勾选顺序写入同一个视频文件。' : '音轨按勾选顺序写入同一个视频文件，可调整顺序。'}</p>
      <div className="explicit-audio-choices" role="group" aria-label="可用于合成的音频轨">
        {available.map(track => {
          const { format } = track
          const selected = selectedIds.has(format.id)
          const disabled = !selected && trackRecipe(video.choice, combineAudio, [...audio, track]).selector.length > maxSelectorLength
          return <label className="checkline explicit-audio-choice" key={format.id}>
            <input type="checkbox" checked={selected} disabled={disabled} aria-label={`加入音轨 ${format.id}`}
              aria-describedby={`${audioLabelId}-${format.id}`}
              onChange={event => setAudio(event.currentTarget.checked ? [...audio, track] : audio.filter(entry => entry !== track))} />
            <span id={`${audioLabelId}-${format.id}`}><strong title={format.formatNote || format.id}>{format.formatNote || format.id}</strong>
              <small title={audioMetadata(format)}>{[format.formatNote ? format.id : null, audioMetadata(format)].filter(Boolean).join(' · ')}</small></span>
          </label>
        })}
      </div>
      {atLimit && <p>格式选择式最多 {maxSelectorLength} 个字符，请移除一条已选音轨后再添加。</p>}
      {audio.length > 0 && <>
        <ol className="explicit-audio-order" aria-label="音轨顺序">
          {hasSourceAudio && <li><span className="explicit-audio-index">1</span><span className="explicit-audio-name">视频原声 · 首条</span></li>}
          {audio.map(({ format }, index) => <li key={format.id}>
            <span className="explicit-audio-index">{index + (hasSourceAudio ? 2 : 1)}</span>
            <span className="explicit-audio-name" title={format.formatNote || format.id}>{format.formatNote || format.id}{format.language && ` · ${format.language}`}
              {index === 0 && !hasSourceAudio ? ' · 首条' : ''}</span>
            <button className="track-action" type="button" aria-label={`上移音轨 ${format.id}`} disabled={index === 0}
              onClick={() => moveAudio(index, -1)}>↑</button>
            <button className="track-action" type="button" aria-label={`下移音轨 ${format.id}`} disabled={index === audio.length - 1}
              onClick={() => moveAudio(index, 1)}>↓</button>
          </li>)}
        </ol>
        <button className="media-link-button" type="button" onClick={() => setAudio([])}>
          {hasSourceAudio ? '仅保留原声' : combineAudio ? '恢复自动合并' : '清除指定音轨'}
        </button>
      </>}
      <label className="checkline explicit-audio-metadata"><input type="checkbox" checked={embedMetadata}
        onChange={event => onEmbedMetadata(event.currentTarget.checked)} /><span>写入语言和媒体信息</span></label>
      <p>列表显示来源提供的语言。启用后将可用语言标签写入成品。</p>
    </div>
  </details>
}

function ChapterRow({ chapter, end, selectedClips, onChoose }: { chapter: Chapter; end: number | null; selectedClips: ClipRange[]; onChoose: Props['onChapter'] }) {
  const usable = end !== null && end > chapter.start
  const selected = usable && selectedClips.some(range => Math.abs(range.start - chapter.start) < .001 && Math.abs(range.end - end) < .001)
  const atLimit = selectedClips.length >= MAX_CLIP_RANGES && selectedClips.every(range => Number.isFinite(range.start) || Number.isFinite(range.end))
  return <li className="chapter-row">
    <div><p title={chapter.title}>{chapter.title}</p><small>{formatClipTime(chapter.start)}{usable && ' – ' + formatClipTime(end)}</small></div>
    <button className="track-action" type="button" aria-label={'以章节作为片段 ' + chapter.title} aria-pressed={selected}
      title={usable ? selected ? '从片段列表移除' : atLimit ? '每条视频最多导出 ' + MAX_CLIP_RANGES + ' 个片段' : '加入片段列表' : '没有已知的结束时间'}
      disabled={!usable || (atLimit && !selected)}
      onClick={() => { if (usable) onChoose(chapter.start, end) }}>{selected ? '已选' : '选片段'}</button>
  </li>
}
