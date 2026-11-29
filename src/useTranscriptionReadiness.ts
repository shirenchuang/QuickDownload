import { useEffect, useState } from 'react'
import { api, message } from './api'
import type { AutomaticTranscriptionOptions } from './api'
import type { TranscriptionSettingsValue } from './transcription'

export type TranscriptionReadiness = 'checking' | 'needed' | 'ready' | 'unavailable'

export function useTranscriptionReadiness(settings: TranscriptionSettingsValue | undefined, enabled: boolean) {
  const [revision, setRevision] = useState(0)
  const [check, setCheck] = useState<{
    executable: string
    model: string
    revision: number
    state: Exclude<TranscriptionReadiness, 'checking'>
  }>()
  const { executable, model } = settings ?? {}

  useEffect(() => {
    if (!enabled || !executable || !model) {
      setCheck(undefined)
      return
    }
    let current = true
    const input = { executable, model, revision }
    function complete(state: Exclude<TranscriptionReadiness, 'checking'>) {
      if (current) setCheck({ ...input, state })
    }
    void api.transcriptionSetup().then(status => complete(status.configurationError ? 'needed' : 'ready'),
      () => complete('unavailable'))
    return () => { current = false }
  }, [enabled, executable, model, revision])

  const state: TranscriptionReadiness = !executable || !model ? 'needed' :
    check?.revision === revision && check.executable === executable && check.model === model ? check.state : 'checking'
  return { state, recheck: () => setRevision(previous => previous + 1) }
}

export function useDeepSeekReadiness(enabled: boolean) {
  const [readiness, setReadiness] = useState<{ configured?: boolean; error?: string }>({})
  useEffect(() => {
    if (!enabled) {
      setReadiness({})
      return
    }
    let current = true
    const unsubscribe = api.onDeepSeekKeyChange(configured => {
      current = false
      setReadiness({ configured })
    })
    void api.deepSeekTranslationStatus().then(
      configured => { if (current) setReadiness({ configured }) },
      failure => { if (current) setReadiness({ configured: false, error: message(failure) }) },
    )
    return () => {
      current = false
      unsubscribe()
    }
  }, [enabled])
  return readiness
}

export function automaticTranscriptionReady(options: AutomaticTranscriptionOptions | undefined,
  model: TranscriptionReadiness, deepSeek: boolean | undefined) {
  return !options || (model === 'ready' && (!options.translateToChinese || deepSeek === true))
}
