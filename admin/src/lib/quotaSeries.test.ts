import { expect, test } from 'bun:test'
import { quotaSeries, quotaKey, quotaLineName, quotaGroup } from './quotaSeries'
import type { MetricsSnapshot, QuotaSnapshot } from '../types'

function snap(ts: number, quotas: QuotaSnapshot[]): MetricsSnapshot {
  return {
    timestamp_ms: ts,
    providers: [],
    provider_health: [{ provider: 'Claude Ultra', health_state: 'healthy', consecutive_failures: 0, in_flight: 0, max_concurrency: null, load_score: null, backoff_ms: 0, available: true, last_failure_ago_ms: null, rate_limited: false, quota: quotas[0], quotas }],
  } as unknown as MetricsSnapshot
}

test('a two window provider yields two series', () => {
  const rows = quotaSeries([snap(1, [{ window: '5h', used_pct: 40 }, { window: '7d', used_pct: 10 }])], null)
  expect(Object.keys(rows[0]).sort()).toEqual([quotaKey('Claude Ultra', '5h'), quotaKey('Claude Ultra', '7d')])
  expect(quotaLineName(quotaKey('Claude Ultra', '5h'))).toBe('Claude Ultra 5h')
  expect(rows[0][quotaKey('Claude Ultra', '7d')]).toBe(10)
})

test('a reset becomes a null point so no vertical drop is drawn', () => {
  const k = quotaKey('Claude Ultra', '5h')
  const rows = quotaSeries([
    snap(1, [{ window: '5h', used_pct: 80, resets_at: 100 }]),
    snap(2, [{ window: '5h', used_pct: 3, resets_at: 200 }]),
    snap(3, [{ window: '5h', used_pct: 5, resets_at: 200 }]),
  ], null)
  expect(rows.map(r => r[k])).toEqual([80, null, 5])
})

test('windows group by scale', () => {
  expect([quotaGroup('5h'), quotaGroup('7d'), quotaGroup('7d_opus'), quotaGroup('extra')]).toEqual(['5h', '7d', '7d', 'other'])
})
