import type { MetricsSnapshot, QuotaSnapshot } from '../types'
import { quotaUsedPct } from './quota'

export const QUOTA_PREFIX = 'quota|'

export type QuotaGroup = '5h' | '7d' | 'other'

export const QUOTA_GROUPS: { id: QuotaGroup; title: string }[] = [
  { id: '5h', title: 'Quota Usage % 5h' },
  { id: '7d', title: 'Quota Usage % 7d' },
  { id: 'other', title: 'Quota Usage % other' },
]

export function quotaGroup(window: string): QuotaGroup {
  if (window.startsWith('5h')) return '5h'
  if (window.startsWith('7d')) return '7d'
  return 'other'
}

export function quotaKey(provider: string, window: string): string {
  return `${QUOTA_PREFIX}${provider}|${window}`
}

export function parseQuotaKey(key: string): { provider: string; window: string } {
  const [provider, window] = key.slice(QUOTA_PREFIX.length).split('|')
  return { provider, window }
}

export function quotaLineName(key: string): string {
  const { provider, window } = parseQuotaKey(key)
  return `${provider} ${window}`
}

function windowsOf(h: { quota?: QuotaSnapshot; quotas?: QuotaSnapshot[] }): QuotaSnapshot[] {
  if (h.quotas && h.quotas.length > 0) return h.quotas
  return h.quota ? [h.quota] : []
}

interface Last { pct: number; resetsAt?: number; instance: number }

const RESET_TIME_JITTER_MS = 60_000

function windowEnded(prev: Last, pct: number, resetsAt: number | undefined, timestampMs: number): boolean {
  if (prev.resetsAt !== undefined && resetsAt !== undefined) return resetsAt - prev.resetsAt > RESET_TIME_JITTER_MS
  if (prev.resetsAt !== undefined) return timestampMs >= prev.resetsAt && pct < prev.pct
  return pct < prev.pct
}

export function instanceKey(base: string, instance: number): string {
  return instance === 0 ? base : `${base}|${instance}`
}

export function baseQuotaKey(key: string): string {
  const { provider, window } = parseQuotaKey(key)
  return quotaKey(provider, window)
}

export function quotaSeries(hist: MetricsSnapshot[], selP: string | null): Record<string, number>[] {
  const last = new Map<string, Last>()
  return hist.map(snap => {
    const out: Record<string, number> = {}
    for (const h of snap.provider_health ?? []) {
      if (selP && h.provider !== selP) continue
      for (const q of windowsOf(h)) {
        const pct = quotaUsedPct(q)
        if (pct === null) continue
        const base = quotaKey(h.provider, q.window ?? 'quota')
        const prev = last.get(base)
        const instance = prev ? prev.instance + (windowEnded(prev, pct, q.resets_at, snap.timestamp_ms) ? 1 : 0) : 0
        out[instanceKey(base, instance)] = pct
        last.set(base, { pct, resetsAt: q.resets_at, instance })
      }
    }
    return out
  })
}
