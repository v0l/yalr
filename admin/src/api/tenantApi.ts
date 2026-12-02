import type { Balances, ProviderStats } from '../types/providerStats'
import type { QuotaCostReport, QuotaFit, UnitWeights, UnitWeightsView } from '../types/quotaCost'
import type { ApprovalView, CreatedApiKey, MyApiKey, VerificationDetail } from '../types/verification'
import type { Payout, WithdrawalOverview } from '../types/payouts'
import { API_BASE_URL } from './client'

async function call<T>(path: string, method = 'GET', body?: unknown): Promise<T> {
  const token = localStorage.getItem('token')
  const response = await fetch(`${API_BASE_URL}/api${path}`, {
    method,
    headers: {
      ...(body !== undefined ? { 'Content-Type': 'application/json' } : {}),
      ...(token ? { Authorization: `Bearer ${token}` } : {}),
    },
    body: body !== undefined ? JSON.stringify(body) : undefined,
  })
  if (!response.ok) {
    const text = await response.text().catch(() => '')
    throw new Error(text || `Request failed (${response.status})`)
  }
  return response.json()
}

const slugPath = (slug: string) => `/providers/${encodeURIComponent(slug)}`

async function callText(path: string): Promise<string> {
  const token = localStorage.getItem('token')
  const response = await fetch(`${API_BASE_URL}/api${path}`, { headers: token ? { Authorization: `Bearer ${token}` } : {} })
  if (!response.ok) throw new Error((await response.text().catch(() => '')) || `Request failed (${response.status})`)
  return response.text()
}

export const tenantApi = {
  quotaFit: (slug: string, window: string, days: number) => call<QuotaFit>(`${slugPath(slug)}/quota-fit?window=${encodeURIComponent(window)}&days=${days}`),
  unitWeights: (slug: string) => call<UnitWeightsView>(`${slugPath(slug)}/unit-weights`),
  setUnitWeights: (slug: string, weights: UnitWeights) => call<UnitWeightsView>(`${slugPath(slug)}/unit-weights`, 'PUT', weights),
  resetUnitWeights: (slug: string) => call<UnitWeightsView>(`${slugPath(slug)}/unit-weights`, 'DELETE'),
  quotaCosts: (window: string, days: number) => call<QuotaCostReport>(`/quota-costs?window=${encodeURIComponent(window)}&days=${days}`),
  quotaCostsCsv: (window: string, days: number) => callText(`/quota-costs?format=csv&window=${encodeURIComponent(window)}&days=${days}`),
  providerStats: (slug: string, days: number) => call<ProviderStats>(`${slugPath(slug)}/stats?days=${days}`),
  checkProvider: (slug: string) => call<{ healthy: boolean; error: string | null }>(`${slugPath(slug)}/check`, 'POST'),
  myBalances: () => call<Balances>('/my/balances'),
  myPayouts: () => call<WithdrawalOverview>('/my/payouts'),
  withdraw: (body: { currency: string; amount_milli: number; method: string; destination: string }) => call<Payout>('/my/payouts', 'POST', body),
  cancelMyPayout: (id: number) => call<Payout>(`/my/payouts/${id}/cancel`, 'POST'),
  listPayouts: (status?: string) => call<Payout[]>(`/payouts${status ? `?status=${status}` : ''}`),
  approvePayout: (id: number) => call<Payout>(`/payouts/${id}/approve`, 'POST'),
  rejectPayout: (id: number, reason: string) => call<Payout>(`/payouts/${id}/reject`, 'POST', { reason }),
  retryPayout: (id: number) => call<Payout>(`/payouts/${id}/retry`, 'POST'),
  settlePayout: (id: number, external_id: string) => call<Payout>(`/payouts/${id}/settle`, 'POST', { external_id }),
  cancelPayout: (id: number) => call<Payout>(`/payouts/${id}/cancel`, 'POST'),
  verifyProvider: (slug: string) => call<ApprovalView>(`${slugPath(slug)}/verify`, 'POST'),
  verifications: (slug: string) => call<VerificationDetail[]>(`${slugPath(slug)}/verifications`),
  setProviderStatus: (slug: string, action: string, reason?: string) => call<ApprovalView>(`${slugPath(slug)}/status`, 'PUT', { action, reason }),
  setProviderReference: (slug: string, is_reference: boolean) => call<ApprovalView>(`${slugPath(slug)}/reference`, 'PUT', { is_reference }),
  listApiKeys: () => call<MyApiKey[]>('/api-keys'),
  createApiKey: (name: string) => call<CreatedApiKey>('/api-keys', 'POST', { name }),
  deleteApiKey: (id: number) => call<{ deleted: boolean }>(`/api-keys/${id}`, 'DELETE'),
}
