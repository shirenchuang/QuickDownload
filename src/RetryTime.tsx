import { useEffect, useState } from 'react'
import { displaySchedule } from './SchedulePicker'

export function useRetryClock(deadlines: Iterable<number | undefined>) {
  const [tick, setTick] = useState(0)
  const now = Date.now() / 1000
  const next = Math.min(...[...deadlines].filter((until): until is number => until !== undefined && until > now))
  useEffect(() => {
    if (!Number.isFinite(next)) return
    const timer = window.setTimeout(() => setTick(previous => previous + 1), Math.max(0, next * 1000 - Date.now()) + 10)
    return () => window.clearTimeout(timer)
  }, [next, tick])
  return now
}

export function RetryTime({ until }: { until: number }) {
  return <>最早可重试时间 <time dateTime={new Date(until * 1000).toISOString()}>{displaySchedule(until)}</time></>
}
