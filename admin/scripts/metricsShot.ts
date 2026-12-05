import puppeteer, { type HTTPRequest } from 'puppeteer-core'
import { mkdirSync, readFileSync } from 'node:fs'
import { join } from 'node:path'

const base = process.env.ADMIN_URL ?? 'http://127.0.0.1:4173'
const out = process.env.SHOT_DIR ?? '/tmp/metrics-shots'
const chrome = process.env.CHROME ?? '/usr/bin/google-chrome'
const now = Date.now()

function health(i: number) {
  const five = (i * 7) % 100
  const resets5 = now + 3_600_000 * (1 + Math.floor(i / 20))
  const quotas = [
    { window: '5h', used_pct: five, resets_at: resets5 + Math.floor(i / 20) * 18_000_000, status: 'allowed' },
    { window: '7d', used_pct: 20 + i / 4, resets_at: now + 86_400_000, status: 'allowed' },
  ]
  return [{ provider: 'Claude Ultra', quota: quotas[0], quotas }]
}

const history = process.env.HISTORY_FILE
  ? JSON.parse(readFileSync(process.env.HISTORY_FILE, 'utf8'))
  : Array.from({ length: 60 }, (_, i) => ({ timestamp_ms: now - (60 - i) * 600_000, providers: [], provider_health: health(i) }))

function body(url: URL): unknown {
  const p = url.pathname
  if (p === '/api/auth/status') return { authenticated: true }
  if (p === '/api/setup/status') return { setup_complete: true, nostr_login: false }
  if (p === '/api/metrics/history') return history
  if (p === '/api/metrics') return { providers: [], recent_events: [], total_requests: 0, total_successes: 0, total_failures: 0 }
  if (p === '/api/metrics/health') return { providers: [] }
  if (p === '/api/quota-costs') return { window: '5h', days: 1, rows: [
    { provider: 'Claude Ultra', model: 'opus', requests: 10, fresh_tokens: 1, cache_write_tokens: 1, cache_read_tokens: 1, output_tokens: 1, list_cost_usd_micro: 4_000_000, quota_units: 100, window_pct: 12.34, metered_requests: 10, cost_usd_per_pct: 0.32, units_per_pct: 8, window_readings: 20, na_reason: null },
    { provider: 'Bob', model: 'sonnet', requests: 1, fresh_tokens: 1, cache_write_tokens: 1, cache_read_tokens: 1, output_tokens: 1, list_cost_usd_micro: 1_000_000, quota_units: 10, window_pct: 0, metered_requests: 0, cost_usd_per_pct: null, units_per_pct: null, window_readings: 1, na_reason: 'only 1 5h readings in range, at least 2 are needed' },
  ] }
  return {}
}

function respond(req: HTTPRequest) {
  const url = new URL(req.url())
  if (url.origin !== new URL(base).origin || !(url.pathname.startsWith('/api/') || url.pathname.startsWith('/v1/'))) return req.continue()
  return req.respond({ status: 200, contentType: 'application/json', body: JSON.stringify(body(url)) })
}

mkdirSync(out, { recursive: true })
const browser = await puppeteer.launch({ executablePath: chrome, headless: true, args: ['--no-sandbox'] })
for (const size of [{ width: 1280, height: 800 }, { width: 390, height: 844 }]) {
  const tab = await browser.newPage()
  await tab.setViewport({ ...size, deviceScaleFactor: 1 })
  await tab.evaluateOnNewDocument(() => {
    localStorage.setItem('token', 't')
    localStorage.setItem('user', JSON.stringify({ username: 'kieran', isAdmin: true }))
  })
  await tab.setRequestInterception(true)
  tab.on('request', respond)
  await tab.goto(base + '/metrics', { waitUntil: 'networkidle0' })
  const titles = await tab.evaluate(() => [...document.querySelectorAll('h3')].map(h => h.textContent))
  const overflow = await tab.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)
  console.log(size.width, JSON.stringify(titles), 'overflow', overflow)
  await tab.screenshot({ path: join(out, `metrics-${size.width}.png`), fullPage: true })
  await tab.close()
}
await browser.close()
