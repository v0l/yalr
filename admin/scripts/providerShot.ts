import puppeteer, { type HTTPRequest } from 'puppeteer-core'
import { mkdirSync } from 'node:fs'
import { join } from 'node:path'
import { providerList, providerStats, verifications } from '../src/fixtures/phone'

const base = process.env.ADMIN_URL ?? 'http://127.0.0.1:4174'
const out = process.env.SHOT_DIR ?? '/tmp/metrics-shots'
const chrome = process.env.CHROME ?? '/usr/bin/google-chrome'

const fit = {
  slug: 'alpha', window: '5h', days: 14, readings: 400, intervals: 120,
  weights: null, capacity_units: null, r_squared: 0.9958, condition_number: 15.5,
  reference: { column: 'cache_read', capacity_units: 6354805280, weights: { cache_read: 1, cache_write: 12.69, output: 44.33 } },
  warnings: ['fresh input is not determined by this data (no fitted effect), so weights relative to it are meaningless'],
}

const rows = [
  { provider: 'alpha', model: 'opus', requests: 10, fresh_tokens: 1, cache_write_tokens: 1, cache_read_tokens: 1, output_tokens: 1, list_cost_usd_micro: 4_000_000, quota_units: 100, window_pct: 12.34, metered_requests: 10, cost_usd_per_pct: 0.32, units_per_pct: 8, window_readings: 20, na_reason: null },
  { provider: 'beta', model: 'sonnet', requests: 1, fresh_tokens: 1, cache_write_tokens: 1, cache_read_tokens: 1, output_tokens: 1, list_cost_usd_micro: 1_000_000, quota_units: 10, window_pct: 0, metered_requests: 0, cost_usd_per_pct: null, units_per_pct: null, window_readings: 1, na_reason: 'only 1 5h readings in range, at least 2 are needed' },
]

function body(url: URL): unknown {
  const p = url.pathname
  if (p === '/api/auth/status') return { authenticated: true }
  if (p === '/api/setup/status') return { setup_complete: true, nostr_login: false }
  if (p === '/api/providers/alpha/stats') return providerStats
  if (p === '/api/providers/alpha/verifications') return verifications
  if (p === '/api/providers') return providerList
  if (p.endsWith('/listing')) return { provider: 'alpha', public: true, models: [], short_names: [] }
  if (p.endsWith('/unit-weights')) return { input: 1, cache_write: 1.25, cache_read: 0.1, output: 5, request: 0, per_second: 0, is_default: true }
  if (p.endsWith('/quota-fit')) return { ...fit, window: url.searchParams.get('window') ?? fit.window }
  if (p === '/api/quota-costs') return { window: '5h', days: 1, rows }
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
  await tab.goto(base + '/providers/alpha', { waitUntil: 'networkidle0' })
  const overflow = await tab.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)
  const useButton = await tab.evaluate(() => document.body.innerText.includes('Use these weights'))
  console.log(size.width, 'overflow', overflow, 'use-button', useButton)
  const panel = await tab.evaluateHandle(() => [...document.querySelectorAll('.panel')].find(p => p.textContent?.includes('Meter unit weights')) ?? document.body)
  await (panel.asElement() as import('puppeteer-core').ElementHandle<Element>).screenshot({ path: join(out, `meter-${size.width}.png`) })
  const cost = await tab.evaluateHandle(() => [...document.querySelectorAll('.panel')].find(p => p.textContent?.includes('Cost per percent')) ?? document.body)
  await (cost.asElement() as import('puppeteer-core').ElementHandle<Element>).screenshot({ path: join(out, `cost-${size.width}.png`) })
  await tab.close()
}
await browser.close()
