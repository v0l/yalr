import { Fragment, useEffect, useState } from 'react'
import { tenantApi } from '@/api/tenantApi'
import type { QuotaCostReport } from '@/types/quotaCost'

const RANGES = [1, 7, 30, 90]
const WINDOWS = ['5h', '7d']

function usd(micro: number): string {
  return `$${(micro / 1_000_000).toLocaleString(undefined, { minimumFractionDigits: 2, maximumFractionDigits: 2 })}`
}

function ratio(value: number | null, digits: number): string {
  return value === null ? 'n/a' : value.toLocaleString(undefined, { maximumFractionDigits: digits })
}

export default function QuotaCostPanel() {
  const [days, setDays] = useState(7)
  const [window, setWindow] = useState('7d')
  const [report, setReport] = useState<QuotaCostReport | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [copied, setCopied] = useState(false)

  useEffect(() => {
    tenantApi.quotaCosts(window, days).then(r => { setError(null); setReport(r) }).catch(e => setError(e instanceof Error ? e.message : 'Failed to load'))
  }, [window, days])

  async function copyCsv() {
    try {
      await navigator.clipboard.writeText(await tenantApi.quotaCostsCsv(window, days))
      setCopied(true)
      setTimeout(() => setCopied(false), 2000)
    } catch (e) { setError(e instanceof Error ? e.message : 'Failed to copy') }
  }

  async function downloadCsv() {
    try {
      const text = await tenantApi.quotaCostsCsv(window, days)
      const url = URL.createObjectURL(new Blob([text], { type: 'text/csv' }))
      const link = document.createElement('a')
      link.href = url
      link.download = `quota-costs-${window}-${days}d.csv`
      link.click()
      URL.revokeObjectURL(url)
    } catch (e) { setError(e instanceof Error ? e.message : 'Failed to download') }
  }

  const rows = report?.rows ?? []

  return (
    <div className="panel p-4 space-y-3">
      <div className="flex items-center justify-between gap-2 flex-wrap">
        <div className="font-mono text-[10px] uppercase tracking-[0.1em] text-muted-foreground">Cost per percent of window</div>
        <div className="flex gap-1 flex-wrap">
          {WINDOWS.map(w => (
            <button key={w} onClick={() => setWindow(w)} className={`font-mono text-[11px] uppercase tracking-wider px-2 py-1 border ${window === w ? 'border-brand/40 bg-brand/10 text-brand' : 'border-border text-muted-foreground hover:text-foreground'}`}>{w} window</button>
          ))}
          {RANGES.map(r => (
            <button key={r} onClick={() => setDays(r)} className={`font-mono text-[11px] uppercase tracking-wider px-2 py-1 border ${days === r ? 'border-brand/40 bg-brand/10 text-brand' : 'border-border text-muted-foreground hover:text-foreground'}`}>{r === 1 ? '24h' : `${r}d`}</button>
          ))}
        </div>
      </div>
      <div className="flex gap-2 flex-wrap">
        <button onClick={copyCsv} className="font-mono text-[11px] uppercase tracking-wider px-2 py-1 border border-border text-muted-foreground hover:text-foreground">{copied ? 'Copied' : 'Copy CSV'}</button>
        <button onClick={downloadCsv} className="font-mono text-[11px] uppercase tracking-wider px-2 py-1 border border-border text-muted-foreground hover:text-foreground">Download CSV</button>
      </div>
      {error && <div className="font-mono text-[12px] text-destructive">{error}</div>}
      <div className="overflow-x-auto">
        <table className="w-full table-scan min-w-[760px]">
          <thead>
            <tr className="border-b border-border/50 text-left font-mono text-[10px] uppercase tracking-[0.1em] text-muted-foreground">
              <th className="px-2 py-2 font-medium">Provider</th>
              <th className="px-2 py-2 font-medium">Model</th>
              <th className="px-2 py-2 font-medium text-right">Requests</th>
              <th className="px-2 py-2 font-medium text-right">Fresh</th>
              <th className="px-2 py-2 font-medium text-right">Cache write</th>
              <th className="px-2 py-2 font-medium text-right">Cache read</th>
              <th className="px-2 py-2 font-medium text-right">Output</th>
              <th className="px-2 py-2 font-medium text-right">List cost</th>
              <th className="px-2 py-2 font-medium text-right">Units</th>
              <th className="px-2 py-2 font-medium text-right">Window used</th>
              <th className="px-2 py-2 font-medium text-right">Cost per 1%</th>
            </tr>
          </thead>
          <tbody>
            {rows.length === 0 ? (
              <tr><td colSpan={11} className="px-2 py-10 text-center font-mono text-[13px] text-muted-foreground">{'>'} NO TRAFFIC IN THIS PERIOD</td></tr>
            ) : rows.map(r => (
              <Fragment key={`${r.provider}/${r.model}`}>
              <tr className="border-b border-border/50 hover:bg-surface font-mono text-[12px] tabular-nums">
                <td className="px-2 py-2.5">{r.provider}</td>
                <td className="px-2 py-2.5">{r.model}</td>
                <td className="px-2 py-2.5 text-right">{r.requests.toLocaleString()}</td>
                <td className="px-2 py-2.5 text-right">{r.fresh_tokens.toLocaleString()}</td>
                <td className="px-2 py-2.5 text-right">{r.cache_write_tokens.toLocaleString()}</td>
                <td className="px-2 py-2.5 text-right">{r.cache_read_tokens.toLocaleString()}</td>
                <td className="px-2 py-2.5 text-right">{r.output_tokens.toLocaleString()}</td>
                <td className="px-2 py-2.5 text-right">{usd(r.list_cost_usd_micro)}</td>
                <td className="px-2 py-2.5 text-right">{ratio(r.quota_units, 0)}</td>
                <td className="px-2 py-2.5 text-right">{r.na_reason ? <span title={r.na_reason}>n/a</span> : `${r.window_pct.toFixed(1)}%`}</td>
                <td className="px-2 py-2.5 text-right">{r.cost_usd_per_pct === null ? <span title={r.na_reason ?? undefined}>n/a</span> : `$${ratio(r.cost_usd_per_pct, 2)}`}</td>
              </tr>
              {r.na_reason && <tr className="border-b border-border/50 font-mono text-[11px] text-muted-foreground"><td colSpan={11} className="px-2 pb-2">{r.provider} / {r.model}: {r.na_reason}</td></tr>}
              </Fragment>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  )
}
