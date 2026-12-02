import puppeteer, { type HTTPRequest } from 'puppeteer-core'
import { mkdirSync } from 'node:fs'
import { join } from 'node:path'
import { apiKeys, models, providerList, providerStats, requestLogDetail, routingSettings, verifications } from '../src/fixtures/phone'

const base = process.env.ADMIN_URL ?? 'http://127.0.0.1:4173'
const out = process.env.SHOT_DIR ?? '/tmp/phone-layout'
const chrome = process.env.CHROME ?? '/usr/bin/google-chrome'

const pages = [
  { name: 'api-keys', path: '/api-keys' },
  { name: 'routing', path: '/routing' },
  { name: 'provider-detail', path: '/providers/alpha' },
  { name: 'request-log-detail', path: '/request-log/1' },
  { name: 'account-models', path: '/account/models' },
]
const sizes = [{ width: 390, height: 844 }, { width: 412, height: 900 }]

function body(url: URL): unknown {
  const p = url.pathname
  if (p === '/api/auth/status') return { authenticated: true }
  if (p === '/api/setup/status') return { setup_complete: true, nostr_login: false }
  if (p === '/api/api-keys') return apiKeys
  if (p === '/api/account/routing') return routingSettings
  if (p === '/v1/models') return { object: 'list', data: models }
  if (p === '/api/providers/alpha/stats') return providerStats
  if (p === '/api/providers/alpha/verifications') return verifications
  if (p === '/api/providers') return providerList
  if (p === '/api/request-log/1') return requestLogDetail
  if (p.endsWith('/listing')) return { provider: 'alpha', public: true, models: [], short_names: [] }
  if (p.endsWith('/unit-weights')) return { input: 1, cache_write: 1, cache_read: 0.1, output: 4, request: 0, per_second: 0, is_default: true }
  if (p.endsWith('/quota-fit')) return { slug: 'alpha', window: '7d', days: 14, readings: 0, intervals: 0, weights: null, capacity_units: null, r_squared: null, condition_number: null, warnings: [] }
  if (p === '/api/quota-costs') return { window: '7d', days: 7, rows: [] }
  return {}
}

function respond(req: HTTPRequest) {
  const url = new URL(req.url())
  if (url.origin !== new URL(base).origin || !(url.pathname.startsWith('/api/') || url.pathname.startsWith('/v1/'))) return req.continue()
  return req.respond({ status: 200, contentType: 'application/json', body: JSON.stringify(body(url)) })
}

mkdirSync(out, { recursive: true })
const browser = await puppeteer.launch({ executablePath: chrome, headless: true, args: ['--no-sandbox'] })
let failed = false
for (const size of sizes) {
  for (const page of pages) {
    const tab = await browser.newPage()
    await tab.setViewport({ ...size, deviceScaleFactor: 1 })
    await tab.evaluateOnNewDocument(() => {
      localStorage.setItem('token', 't')
      localStorage.setItem('user', JSON.stringify({ username: 'kieran', isAdmin: false }))
      localStorage.setItem('account_key', 'sk-test')
    })
    await tab.setRequestInterception(true)
    tab.on('request', respond)
    await tab.goto(base + page.path, { waitUntil: 'networkidle0' })
    await tab.waitForSelector('table', { timeout: 5000 }).catch(async () => {
      await tab.screenshot({ path: join(out, `missing-${page.name}-${size.width}.png`) })
      console.log(await tab.evaluate(() => document.body.innerText.slice(0, 300)))
      throw new Error(`no table on ${page.name}`)
    })
    const result = await tab.evaluate(() => ({
      docWidth: document.documentElement.scrollWidth,
      innerWidth: window.innerWidth,
      tables: [...document.querySelectorAll('table')].map(t => {
        const wrap = t.closest('.overflow-x-auto') as HTMLElement | null
        return { wrapped: !!wrap, wrapClient: wrap?.clientWidth ?? 0, wrapScroll: wrap?.scrollWidth ?? 0, overflowX: wrap ? getComputedStyle(wrap).overflowX : '' }
      }),
    }))
    const noPageOverflow = result.docWidth <= result.innerWidth
    const tablesContained = result.tables.length > 0 && result.tables.every(t => t.wrapped && t.overflowX === 'auto')
    const ok = noPageOverflow && tablesContained
    if (!ok) failed = true
    console.log(`${ok ? 'ok  ' : 'FAIL'} ${size.width}x${size.height} ${page.name} doc=${result.docWidth}/${result.innerWidth} tables=${JSON.stringify(result.tables)}`)
    await tab.screenshot({ path: join(out, `${page.name}-${size.width}.png`) })
    await tab.close()
  }
}
await browser.close()
process.exit(failed ? 1 : 0)
