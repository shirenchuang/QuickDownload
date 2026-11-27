import { useEffect, useState } from 'react'
import { api } from './api'
import type { TranscriptionSettingsValue } from './transcription'

type Readiness = 'checking' | 'needed' | 'ready' | 'unavailable'

export function useTranscriptionReadiness(settings: TranscriptionSettingsValue | undefined, enabled: boolean) {
  const [revision, setRevision] = useState(0)
  const [check, setCheck] = useState<{
    executable: string
    model: string
    revision: number
    state: Exclude<Readiness, 'checking'>
  }>()
  const { executable, model } = settings ?? {}

  useEffect(() => {
    if (!enabled || !executable || !model) return
    let current = true
    const input = { executable, model, revision }
    function complete(state: Exclude<Readiness, 'checking'>) {
      if (current) setCheck({ ...input, state })
    }
    void api.transcriptionSetup().then(status => complete(status.configurationError ? 'needed' : 'ready'),
      () => complete('unavailable'))
    return () => { current = false }
  }, [enabled, executable, model, revision])

  const state: Readiness = !executable || !model ? 'needed' :
    check?.revision === revision && check.executable === executable && check.model === model ? check.state : 'checking'
  return { state, recheck: () => setRevision(previous => previous + 1) }
}
