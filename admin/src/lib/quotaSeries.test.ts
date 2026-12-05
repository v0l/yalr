import { expect, test } from 'bun:test'
import { quotaSeries, quotaKey, quotaLineName, quotaGroup, instanceKey, baseQuotaKey } from './quotaSeries'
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

const H = 3_600_000

test('a reset starts a new series so no vertical drop is drawn', () => {
  const k = quotaKey('Claude Ultra', '5h')
  const k1 = instanceKey(k, 1)
  const rows = quotaSeries([
    snap(1, [{ window: '5h', used_pct: 80, resets_at: 100 }]),
    snap(2, [{ window: '5h', used_pct: 3, resets_at: 100 + 5 * H }]),
    snap(3, [{ window: '5h', used_pct: 5, resets_at: 100 + 5 * H }]),
  ], null)
  expect(rows).toEqual([{ [k]: 80 }, { [k1]: 3 }, { [k1]: 5 }])
})

test('a missing sample inside a window stays on one series', () => {
  const k = quotaKey('Claude Ultra', '5h')
  const rows = quotaSeries([
    snap(1, [{ window: '5h', used_pct: 10, resets_at: 5 * H }]),
    snap(2, []),
    snap(3, [{ window: '5h', used_pct: 12, resets_at: 5 * H + 250 }]),
  ], null)
  expect(rows).toEqual([{ [k]: 10 }, {}, { [k]: 12 }])
})

test('reported reset time jitter is not a reset', () => {
  const k = quotaKey('Claude Ultra', '7d')
  const rows = quotaSeries([
    snap(1, [{ window: '7d', used_pct: 82, resets_at: 7 * H }]),
    snap(2, [{ window: '7d', used_pct: 82, resets_at: 7 * H - 700 }]),
    snap(3, [{ window: '7d', used_pct: 81, resets_at: 7 * H }]),
  ], null)
  expect(rows.map(r => Object.keys(r))).toEqual([[k], [k], [k]])
})

test('a drop with no reset time ends the window', () => {
  const k = quotaKey('Claude Ultra', '5h')
  const rows = quotaSeries([snap(1, [{ window: '5h', used_pct: 76 }]), snap(2, [{ window: '5h', used_pct: 0 }])], null)
  expect(rows).toEqual([{ [k]: 76 }, { [instanceKey(k, 1)]: 0 }])
})

test('a series of one point is flagged for a dot', () => {
  const k = quotaKey('Claude Ultra', '7d')
  const rows = quotaSeries([snap(1, [{ window: '7d', used_pct: 40 }])], null)
  expect(Object.keys(rows[0])).toEqual([k])
  expect(baseQuotaKey(instanceKey(k, 2))).toBe(k)
})

test('windows group by scale', () => {
  expect([quotaGroup('5h'), quotaGroup('7d'), quotaGroup('7d_opus'), quotaGroup('extra')]).toEqual(['5h', '7d', '7d', 'other'])
})
