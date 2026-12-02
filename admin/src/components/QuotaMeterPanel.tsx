import { useEffect, useState } from 'react'
import { tenantApi } from '@/api/tenantApi'
import type { QuotaFit, UnitWeights, UnitWeightsView } from '@/types/quotaCost'
import { Input } from '@/components/ui/input'

const FIELDS: { key: keyof UnitWeights; label: string }[] = [
  { key: 'input', label: 'Fresh input' },
  { key: 'cache_write', label: 'Cache write' },
  { key: 'cache_read', label: 'Cache read' },
  { key: 'output', label: 'Output' },
  { key: 'request', label: 'Per request' },
  { key: 'per_second', label: 'Per second' },
]

const WINDOWS = ['5h', '7d']

function number(value: number | null | undefined, digits = 3): string {
  return typeof value === 'number' ? value.toLocaleString(undefined, { maximumFractionDigits: digits }) : 'n/a'
}

function WeightInputs({ weights, onChange }: { weights: UnitWeights; onChange: (w: UnitWeights) => void }) {
  return (
    <div className="grid grid-cols-2 sm:grid-cols-3 lg:grid-cols-6 gap-2">
      {FIELDS.map(f => (
        <label key={f.key} className="flex flex-col gap-1">
          <span className="font-mono text-[10px] uppercase tracking-[0.1em] text-muted-foreground">{f.label}</span>
          <Input
            type="number"
            min={0}
            step="any"
            value={weights[f.key]}
            onChange={e => onChange({ ...weights, [f.key]: Math.max(0, Number(e.target.value) || 0) })}
            className="font-mono tabular-nums bg-surface border-border text-foreground"
          />
        </label>
      ))}
    </div>
  )
}

export default function QuotaMeterPanel({ slug }: { slug: string }) {
  const [view, setView] = useState<UnitWeightsView | null>(null)
  const [draft, setDraft] = useState<UnitWeights | null>(null)
  const [fit, setFit] = useState<QuotaFit | null>(null)
  const [window, setWindow] = useState('7d')
  const [message, setMessage] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)

  useEffect(() => {
    tenantApi.unitWeights(slug).then(v => { setView(v); setDraft(v) }).catch(() => setView(null))
  }, [slug])

  useEffect(() => {
    tenantApi.quotaFit(slug, window, 14).then(setFit).catch(e => setError(e instanceof Error ? e.message : 'Failed to load fit'))
  }, [slug, window])

  async function save() {
    if (!draft) return
    setError(null)
    try {
      const saved = await tenantApi.setUnitWeights(slug, draft)
      setView(saved)
      setMessage('Weights saved')
    } catch (e) { setError(e instanceof Error ? e.message : 'Failed to save') }
  }

  async function reset() {
    setError(null)
    try {
      const saved = await tenantApi.resetUnitWeights(slug)
      setView(saved)
      setDraft(saved)
      setMessage('Weights reset to the list ratios')
    } catch (e) { setError(e instanceof Error ? e.message : 'Failed to reset') }
  }

  function applyFitted() {
    if (fit?.weights) setDraft({ ...fit.weights })
  }

  return (
    <div className="panel p-4 space-y-4">
      <div className="flex items-baseline justify-between gap-2 flex-wrap">
        <div className="font-mono text-[10px] uppercase tracking-[0.1em] text-muted-foreground">Meter unit weights</div>
        {view && <span className="font-mono text-[11px] text-muted-foreground">{view.is_default ? 'Anthropic list ratios' : 'Custom weights'}</span>}
      </div>
      {draft && <WeightInputs weights={draft} onChange={setDraft} />}
      <div className="flex gap-2 flex-wrap">
        <button onClick={save} className="font-mono text-[11px] uppercase tracking-wider px-2 py-1 border border-brand/40 bg-brand/10 text-brand hover:bg-brand/20">Save weights</button>
        <button onClick={reset} className="font-mono text-[11px] uppercase tracking-wider px-2 py-1 border border-border text-muted-foreground hover:text-foreground">Reset to list ratios</button>
      </div>
      {message && <div className="font-mono text-[12px] text-brand">{message}</div>}
      {error && <div className="font-mono text-[12px] text-destructive">{error}</div>}

      <div className="border-t border-border/50 pt-4 space-y-3">
        <div className="flex items-baseline justify-between gap-2 flex-wrap">
          <div className="font-mono text-[10px] uppercase tracking-[0.1em] text-muted-foreground">Fitted from quota history, last 14 days</div>
          <div className="flex gap-1">
            {WINDOWS.map(w => (
              <button
                key={w}
                onClick={() => setWindow(w)}
                className={`font-mono text-[11px] uppercase tracking-wider px-2 py-1 border ${window === w ? 'border-brand/40 bg-brand/10 text-brand' : 'border-border text-muted-foreground hover:text-foreground'}`}
              >
                {w}
              </button>
            ))}
          </div>
        </div>
        {!fit || fit.window !== window ? (
          <div className="font-mono text-[13px] text-muted-foreground">{'>'} LOADING FIT</div>
        ) : (
          <>
            <div className="grid grid-cols-2 lg:grid-cols-4 gap-2 font-mono tabular-nums">
              <FitStat label="Usable intervals" value={String(fit.intervals)} />
              <FitStat label="Capacity per window" value={fit.capacity_units === null ? 'not fitted' : number(fit.capacity_units, 0)} />
              <FitStat label="R squared" value={number(fit.r_squared)} />
              <FitStat label="Condition number" value={number(fit.condition_number, 1)} />
            </div>
            {fit.weights && (
              <div className="flex flex-wrap gap-x-6 gap-y-1 font-mono text-[12px] tabular-nums">
                {FIELDS.filter(f => f.key !== 'input').map(f => (
                  <span key={f.key}><span className="text-muted-foreground">{f.label}</span> {number(fit.weights?.[f.key])}</span>
                ))}
                <button onClick={applyFitted} className="text-brand hover:underline">Use these weights</button>
              </div>
            )}
            {!fit.weights && fit.reference && (
              <div className="font-mono text-[12px] tabular-nums space-y-1">
                <div className="text-muted-foreground">Relative to the best determined column ({fit.reference.column.replace('_', ' ')} = 1), capacity {number(fit.reference.capacity_units, 0)} units</div>
                <div className="flex flex-wrap gap-x-6 gap-y-1">
                  {Object.entries(fit.reference.weights).filter(([k]) => k !== fit.reference?.column).map(([k, v]) => (
                    <span key={k}><span className="text-muted-foreground">{k.replace('_', ' ')}</span> {number(v)}</span>
                  ))}
                </div>
              </div>
            )}
            {(fit.weights === null || fit.warnings.some(w => w.includes('collinear'))) && (
              <div className="font-mono text-[12px] text-warning">Weak fit: these numbers are not trusted as meter unit weights until the warnings below clear</div>
            )}
            {fit.warnings.map(w => (
              <div key={w} className="font-mono text-[12px] text-warning break-words">{w}</div>
            ))}
          </>
        )}
      </div>
    </div>
  )
}

function FitStat({ label, value }: { label: string; value: string }) {
  return (
    <div className="border border-border/50 p-2">
      <div className="font-mono text-[10px] uppercase tracking-[0.1em] text-muted-foreground mb-1">{label}</div>
      <div className="text-[14px] text-foreground break-words">{value}</div>
    </div>
  )
}
