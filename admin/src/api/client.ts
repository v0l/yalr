import type {
  Provider,
  OAuthProviderKind,
  OAuthStartResponse,
  OAuthCompleteResponse,
  Model,
  MetricsResponse,
  HealthResponse,
  ProviderCreateRequest,
  ProviderUpdateRequest,
  ModelSyncReport,
  ApiKey,
  ApiKeyListItem,
  RouterConfig,
  User,
  CreateUserRequest,
  UpdateUserRequest,
  UserDetailResponse,
  RoutingConfigFull,
  RoutingConfigCreateRequest,
  RoutingConfigUpdateRequest,
  RoutingConfigProviderCreateRequest,
  RoutingConfigProviderUpdateRequest,
  ProviderListItem,
  TopupResponse,
  TopupRequest,
  UserModelPermission,
  CreateUserModelPermission,
  DeleteUserModelPermissionResponse,
  RequestLogSummary,
  RequestLogDetail,
  RequestLogBodies,
  RequestLogQuery,
  UsageReport,
} from '../types'

export const API_BASE_URL = import.meta.env.VITE_API_URL || window.location.origin

async function request<T>(endpoint: string, options?: RequestInit): Promise<T> {
  const token = localStorage.getItem('token')
  const response = await fetch(`${API_BASE_URL}${endpoint}`, {
    ...options,
    headers: {
      'Content-Type': 'application/json',
      ...(token ? { Authorization: `Bearer ${token}` } : {}),
      ...options?.headers,
    },
  })

  if (!response.ok) {
    if (response.status === 401) {
      localStorage.removeItem('token')
      window.location.href = '/login'
    }
    const error = await response.text().catch(() => 'Unknown error')
    throw new Error(`API Error: ${response.status} - ${error}`)
  }

  return response.json()
}

async function getAuthHeaders(): Promise<HeadersInit> {
  const token = localStorage.getItem('token')
  return token ? { Authorization: `Bearer ${token}` } : {}
}

async function audioErrorMessage(response: Response, fallback: string): Promise<string> {
  if (response.status === 401) {
    localStorage.removeItem('token')
    window.location.href = '/login'
  }
  const body = await response.text().catch(() => '')
  try {
    const parsed = JSON.parse(body)
    if (parsed?.error?.message) return parsed.error.message
  } catch {
    // Non-JSON error body (proxy HTML, plain text); fall through to the raw text.
  }
  return body || `${fallback} (${response.status})`
}

export const api = {
  async getKeyUsage(id: number, hours: number): Promise<UsageReport> {
    return request(`/api/api-keys/${id}/usage?hours=${hours}`)
  },

  async getUserUsage(id: number, hours: number): Promise<UsageReport> {
    return request(`/api/users/${id}/usage?hours=${hours}`)
  },

  async getRequestLog(query: RequestLogQuery = {}): Promise<RequestLogSummary[]> {
    const params = new URLSearchParams()
    for (const [key, value] of Object.entries(query)) {
      if (value !== undefined && value !== '') params.set(key, String(value))
    }
    const qs = params.toString()
    return request(`/api/request-log${qs ? `?${qs}` : ''}`)
  },

  async getRequestLogDetail(id: number): Promise<RequestLogDetail> {
    return request(`/api/request-log/${id}`)
  },

  async getRequestLogBodies(id: number): Promise<RequestLogBodies> {
    return request(`/api/request-log/${id}/bodies`)
  },

  async getHealth(): Promise<HealthResponse> {
    return request('/api/health')
  },

  async checkSetupComplete(): Promise<{ setup_complete: boolean; nostr_login: boolean }> {
    return request('/api/setup/status')
  },

  async setupFirstUser(username: string, password: string): Promise<void> {
    return request('/api/auth/setup', {
      method: 'POST',
      body: JSON.stringify({ username, password }),
    })
  },

  async login(credentials: { username: string; password: string }): Promise<{ token: string; username: string; isAdmin: boolean }> {
    const response = await fetch(`${API_BASE_URL}/api/auth/login`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(credentials),
    })
    
    if (!response.ok) {
      const error = await response.text().catch(() => 'Unknown error')
      throw new Error(`Login failed: ${error}`)
    }
    
    const body: { token: string; username: string; is_admin: boolean } = await response.json()
    return { token: body.token, username: body.username, isAdmin: body.is_admin }
  },

  async getProviders(): Promise<{ providers: Provider[] }> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/providers`, { headers })
    
    if (!response.ok) {
      if (response.status === 401) {
        localStorage.removeItem('token')
        window.location.href = '/login'
      }
      throw new Error('Failed to fetch providers')
    }
    
    return response.json()
  },

  async createProvider(data: ProviderCreateRequest): Promise<Provider> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/providers`, {
      method: 'POST',
      headers: { ...headers, 'Content-Type': 'application/json' },
      body: JSON.stringify(data),
    })
    
    if (!response.ok) {
      if (response.status === 401) {
        localStorage.removeItem('token')
        window.location.href = '/login'
      }
      throw new Error((await response.text().catch(() => '')) || 'Failed to create provider')
    }
    
    return response.json()
  },

  async deleteProvider(slug: string): Promise<{ deleted: boolean; slug: string }> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/providers/${slug}`, {
      method: 'DELETE',
      headers,
    })
    
    if (!response.ok) {
      if (response.status === 401) {
        localStorage.removeItem('token')
        window.location.href = '/login'
      }
      throw new Error('Failed to delete provider')
    }
    
    return response.json()
  },

  async updateProvider(slug: string, data: ProviderUpdateRequest): Promise<Provider> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/providers/${slug}`, {
      method: 'PUT',
      headers: { ...headers, 'Content-Type': 'application/json' },
      body: JSON.stringify(data),
    })
    
    if (!response.ok) {
      if (response.status === 401) {
        localStorage.removeItem('token')
        window.location.href = '/login'
      }
      throw new Error((await response.text().catch(() => '')) || 'Failed to update provider')
    }
    
    return response.json()
  },

  async generateProviderApiKey(slug: string): Promise<{ api_key: string; credit_id?: string; provider: Provider }> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/providers/${slug}/generate-api-key`, {
      method: 'POST',
      headers,
    })
    
    if (!response.ok) {
      if (response.status === 401) {
        localStorage.removeItem('token')
        window.location.href = '/login'
      }
      const error = await response.json().catch(() => ({ error: 'Failed to generate API key' }))
      throw new Error(error.error || 'Failed to generate API key')
    }
    
    return response.json()
  },

  async startOAuth(provider: OAuthProviderKind, name: string, slug: string): Promise<OAuthStartResponse> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/oauth/start`, {
      method: 'POST',
      headers: { ...headers, 'Content-Type': 'application/json' },
      body: JSON.stringify({ provider, name, slug }),
    })
    if (!response.ok) {
      const error = await response.text()
      throw new Error(error || 'Failed to start OAuth flow')
    }
    return response.json()
  },

  async completeOAuth(state: string, code: string): Promise<OAuthCompleteResponse> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/oauth/complete`, {
      method: 'POST',
      headers: { ...headers, 'Content-Type': 'application/json' },
      body: JSON.stringify({ state, code }),
    })
    if (!response.ok) {
      const error = await response.text()
      throw new Error(error || 'Failed to complete OAuth flow')
    }
    return response.json()
  },

  async reauthOAuth(slug: string, provider: OAuthProviderKind): Promise<OAuthStartResponse> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/oauth/${slug}/reauth`, {
      method: 'POST',
      headers: { ...headers, 'Content-Type': 'application/json' },
      body: JSON.stringify({ provider }),
    })
    if (!response.ok) {
      const error = await response.text()
      throw new Error(error || 'Failed to start re-auth')
    }
    return response.json()
  },

  async topupProvider(slug: string, data: TopupRequest): Promise<TopupResponse> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/providers/${slug}/topup`, {
      method: 'POST',
      headers: { ...headers, 'Content-Type': 'application/json' },
      body: JSON.stringify(data),
    })
    
    if (!response.ok) {
      if (response.status === 401) {
        localStorage.removeItem('token')
        window.location.href = '/login'
      }
      const error = await response.json().catch(() => ({ error: 'Failed to create topup' }))
      throw new Error(error.error || 'Failed to create topup')
    }
    
    return response.json()
  },

  async getModels(): Promise<{ object: string; data: Model[] }> {
    return request('/v1/models')
  },

  async transcribeAudio(
    audio: Blob,
    model: string,
    options?: { language?: string; fileName?: string; signal?: AbortSignal },
  ): Promise<string> {
    const headers = await getAuthHeaders()
    const form = new FormData()
    form.append('model', model)
    form.append('file', audio, options?.fileName ?? 'recording.webm')
    if (options?.language) form.append('language', options.language)

    const response = await fetch(`${API_BASE_URL}/v1/audio/transcriptions`, {
      method: 'POST',
      headers,
      body: form,
      signal: options?.signal,
    })

    if (!response.ok) {
      throw new Error(await audioErrorMessage(response, 'Transcription failed'))
    }

    const payload = await response.json()
    return typeof payload?.text === 'string' ? payload.text : ''
  },

  async getVoices(model: string): Promise<string[]> {
    const response = await request<{ model: string; voices: string[] }>(
      `/v1/audio/voices?model=${encodeURIComponent(model)}`,
    )
    return response.voices
  },

  async synthesizeSpeech(
    model: string,
    input: string,
    options?: { voice?: string; responseFormat?: string; signal?: AbortSignal },
  ): Promise<Blob> {
    const headers = await getAuthHeaders()
    // mp3 by default: OpenRouter serves raw pcm otherwise, which <audio> cannot
    // play. An empty voice is omitted, since a null fails their schema.
    const body: Record<string, unknown> = {
      model,
      input,
      response_format: options?.responseFormat ?? 'mp3',
    }
    if (options?.voice) body.voice = options.voice

    const response = await fetch(`${API_BASE_URL}/v1/audio/speech`, {
      method: 'POST',
      headers: { ...headers, 'Content-Type': 'application/json' },
      body: JSON.stringify(body),
      signal: options?.signal,
    })

    if (!response.ok) {
      throw new Error(await audioErrorMessage(response, 'Speech synthesis failed'))
    }

    return response.blob()
  },

  async getHealthOverview(): Promise<import('../types').HealthOverviewResponse> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/metrics/health`, { headers })
    
    if (!response.ok) {
      if (response.status === 401) {
        localStorage.removeItem('token')
        window.location.href = '/login'
      }
      throw new Error('Failed to fetch health overview')
    }
    
    return response.json()
  },

  async getMetricsHistory(): Promise<import('../types').MetricsSnapshot[]> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/metrics/history`, { headers })
    
    if (!response.ok) {
      if (response.status === 401) {
        localStorage.removeItem('token')
        window.location.href = '/login'
      }
      throw new Error('Failed to fetch metrics history')
    }
    
    return response.json()
  },

  async getMetrics(): Promise<MetricsResponse> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/metrics`, { headers })
    
    if (!response.ok) {
      if (response.status === 401) {
        localStorage.removeItem('token')
        window.location.href = '/login'
      }
      throw new Error('Failed to fetch metrics')
    }
    
    return response.json()
  },

  async getApiKeys(): Promise<ApiKeyListItem[]> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/api-keys`, { headers })
    
    if (!response.ok) {
      if (response.status === 401) {
        localStorage.removeItem('token')
        window.location.href = '/login'
      }
      throw new Error('Failed to fetch API keys')
    }
    
    return response.json()
  },

  async createApiKey(name: string, expiresInDays?: number, userId?: number): Promise<ApiKey> {
    const headers = await getAuthHeaders()
    const endpoint = userId 
      ? `/api/users/${userId}/api-keys`
      : '/api/api-keys'
    const response = await fetch(`${API_BASE_URL}${endpoint}`, {
      method: 'POST',
      headers: { ...headers, 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, expires_in_days: expiresInDays }),
    })
    
    if (!response.ok) {
      if (response.status === 401) {
        localStorage.removeItem('token')
        window.location.href = '/login'
      }
      throw new Error('Failed to create API key')
    }
    
    return response.json()
  },

  async deleteApiKey(id: number): Promise<{ deleted: boolean; id: number }> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/api-keys/${id}`, {
      method: 'DELETE',
      headers,
    })
    
    if (!response.ok) {
      if (response.status === 401) {
        localStorage.removeItem('token')
        window.location.href = '/login'
      }
      throw new Error('Failed to delete API key')
    }
    
    return response.json()
  },

  async disableApiKey(id: number): Promise<{ disabled: boolean; id: number }> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/api-keys/${id}/disable`, {
      method: 'POST',
      headers,
    })
    
    if (!response.ok) {
      if (response.status === 401) {
        localStorage.removeItem('token')
        window.location.href = '/login'
      }
      throw new Error('Failed to disable API key')
    }
    
    return response.json()
  },

  async enableApiKey(id: number): Promise<{ enabled: boolean; id: number }> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/api-keys/${id}/enable`, {
      method: 'POST',
      headers,
    })
    
    if (!response.ok) {
      if (response.status === 401) {
        localStorage.removeItem('token')
        window.location.href = '/login'
      }
      throw new Error('Failed to enable API key')
    }
    
    return response.json()
  },

  async syncProviderModels(slug: string): Promise<{
    provider: string
    models: Record<string, unknown>[]
    total_count: number
  }> {
    return request(`/models/sync/${slug}`)
  },

  async detectModelDiscrepancies(models: Record<string, unknown>): Promise<ModelSyncReport[]> {
    return request('/models/discrepancies', {
      method: 'POST',
      body: JSON.stringify({ models }),
    })
  },

  async getRouterConfig(): Promise<RouterConfig> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/config`, { headers })
    
    if (!response.ok) {
      if (response.status === 401) {
        localStorage.removeItem('token')
        window.location.href = '/login'
      }
      throw new Error('Failed to fetch router config')
    }
    
    return response.json()
  },

  async getRoutingConfigs(): Promise<RoutingConfigFull[]> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/routing-configs`, { headers })
    
    if (!response.ok) {
      if (response.status === 401) {
        localStorage.removeItem('token')
        window.location.href = '/login'
      }
      throw new Error('Failed to fetch routing configs')
    }
    
    return response.json()
  },

  async createRoutingConfig(data: RoutingConfigCreateRequest): Promise<RoutingConfigFull> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/routing-configs`, {
      method: 'POST',
      headers: { ...headers, 'Content-Type': 'application/json' },
      body: JSON.stringify(data),
    })
    
    if (!response.ok) {
      if (response.status === 401) {
        localStorage.removeItem('token')
        window.location.href = '/login'
      }
      throw new Error('Failed to create routing config')
    }
    
    return response.json()
  },

  async updateRoutingConfig(id: number, data: RoutingConfigUpdateRequest): Promise<RoutingConfigFull> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/routing-configs/${id}`, {
      method: 'PUT',
      headers: { ...headers, 'Content-Type': 'application/json' },
      body: JSON.stringify(data),
    })
    
    if (!response.ok) {
      if (response.status === 401) {
        localStorage.removeItem('token')
        window.location.href = '/login'
      }
      throw new Error('Failed to update routing config')
    }
    
    return response.json()
  },

  async deleteRoutingConfig(id: number): Promise<{ message: string; id: number }> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/routing-configs/${id}`, {
      method: 'DELETE',
      headers,
    })
    
    if (!response.ok) {
      if (response.status === 401) {
        localStorage.removeItem('token')
        window.location.href = '/login'
      }
      throw new Error('Failed to delete routing config')
    }
    
    return response.json()
  },

  async getProvidersList(): Promise<ProviderListItem[]> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/providers`, { headers })
    
    if (!response.ok) {
      if (response.status === 401) {
        localStorage.removeItem('token')
        window.location.href = '/login'
      }
      throw new Error('Failed to fetch providers')
    }
    
    const data = await response.json()
    return data.providers
  },

  async getProviderModels(slug: string): Promise<{ provider: string; models: { id: string; created: number; owned_by: string }[]; total_count: number }> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/providers/${slug}/models`, { headers })
    
    if (!response.ok) {
      if (response.status === 401) {
        localStorage.removeItem('token')
        window.location.href = '/login'
      }
      throw new Error('Failed to fetch provider models')
    }
    
    return response.json()
  },

  async addProviderToConfig(data: RoutingConfigProviderCreateRequest): Promise<{ message: string }> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/routing-configs/providers`, {
      method: 'POST',
      headers: { ...headers, 'Content-Type': 'application/json' },
      body: JSON.stringify(data),
    })
    
    if (!response.ok) {
      if (response.status === 401) {
        localStorage.removeItem('token')
        window.location.href = '/login'
      }
      const detail = (await response.text().catch(() => '')).trim()
      throw new Error(detail || 'Failed to add provider to routing config')
    }
    
    return response.json()
  },

  async updateProviderInConfig(id: number, data: RoutingConfigProviderUpdateRequest): Promise<{ message: string }> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/routing-configs/providers/${id}`, {
      method: 'PUT',
      headers: { ...headers, 'Content-Type': 'application/json' },
      body: JSON.stringify(data),
    })
    
    if (!response.ok) {
      if (response.status === 401) {
        localStorage.removeItem('token')
        window.location.href = '/login'
      }
      throw new Error('Failed to update provider in routing config')
    }
    
    return response.json()
  },

  async deleteProviderFromConfig(id: number): Promise<{ message: string; id: number }> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/routing-configs/providers/${id}`, {
      method: 'DELETE',
      headers,
    })
    
    if (!response.ok) {
      if (response.status === 401) {
        localStorage.removeItem('token')
        window.location.href = '/login'
      }
      throw new Error('Failed to delete provider from routing config')
    }
    
    return response.json()
  },

  // User Management
  async getUsers(page: { before?: number; search?: string; limit?: number } = {}): Promise<User[]> {
    const headers = await getAuthHeaders()
    const params = new URLSearchParams()
    if (page.before) params.set('before', String(page.before))
    if (page.search) params.set('search', page.search)
    if (page.limit) params.set('limit', String(page.limit))
    const query = params.toString()
    const response = await fetch(`${API_BASE_URL}/api/users${query ? `?${query}` : ''}`, { headers })
    
    if (!response.ok) {
      if (response.status === 401) {
        localStorage.removeItem('token')
        window.location.href = '/login'
      }
      throw new Error('Failed to fetch users')
    }
    
    return response.json()
  },

  async createUser(data: CreateUserRequest): Promise<{ message: string; user: User }> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/users`, {
      method: 'POST',
      headers: { ...headers, 'Content-Type': 'application/json' },
      body: JSON.stringify(data),
    })
    
    if (!response.ok) {
      if (response.status === 401) {
        localStorage.removeItem('token')
        window.location.href = '/login'
      }
      throw new Error('Failed to create user')
    }
    
    return response.json()
  },

  async updateUser(id: number, data: UpdateUserRequest): Promise<User> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/users/${id}`, {
      method: 'PUT',
      headers: { ...headers, 'Content-Type': 'application/json' },
      body: JSON.stringify(data),
    })
    
    if (!response.ok) {
      if (response.status === 401) {
        localStorage.removeItem('token')
        window.location.href = '/login'
      }
      throw new Error('Failed to update user')
    }
    
    return response.json()
  },

  async cleanupUnusedAccounts(from: string, to: string, dryRun: boolean): Promise<{ dry_run: boolean; matched: number; deleted: number }> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/users/cleanup`, {
      method: 'POST',
      headers: { ...headers, 'Content-Type': 'application/json' },
      body: JSON.stringify({ from, to, dry_run: dryRun }),
    })
    if (!response.ok) throw new Error((await response.text()) || 'Cleanup failed')
    return response.json()
  },

  async deleteUser(id: number): Promise<{ message: string }> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/users/${id}`, {
      method: 'DELETE',
      headers,
    })
    
    if (!response.ok) {
      if (response.status === 401) {
        localStorage.removeItem('token')
        window.location.href = '/login'
      }
      throw new Error('Failed to delete user')
    }
    
    return response.json()
  },

  async getUser(id: number): Promise<UserDetailResponse> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/users/${id}`, { headers })
    
    if (!response.ok) {
      if (response.status === 401) {
        localStorage.removeItem('token')
        window.location.href = '/login'
      }
      throw new Error('Failed to fetch user')
    }
    
    return response.json()
  },

  // ── Payments / Balance ─────────────────────────────────────────────

  async getAllBalances(): Promise<import('../types').UserBalanceEntry[]> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/payments/balances`, { headers })
    if (!response.ok) throw new Error('Failed to fetch balances')
    return response.json()
  },

  async getUserBalanceDetail(userId: number): Promise<import('../types').UserBalanceDetail> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/payments/balances/${userId}`, { headers })
    if (!response.ok) throw new Error('Failed to fetch balance details')
    return response.json()
  },

  async adjustBalance(kind: import('../types').BalanceAdjustKind, data: import('../types').AdjustBalanceRequest): Promise<import('../types').AdjustBalanceResponse> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/payments/${kind}`, {
      method: 'POST',
      headers: { ...headers, 'Content-Type': 'application/json' },
      body: JSON.stringify(data),
    })
    if (!response.ok) throw new Error((await response.text().catch(() => '')) || `Failed to ${kind} user`)
    return response.json()
  },

  async listCurrencies(): Promise<import('../types').CurrencyOption[]> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/payments/currencies`, { headers })
    if (!response.ok) throw new Error('Failed to load currencies')
    return response.json()
  },

  async getFailoverPenalties(): Promise<import('../types').FailoverPenaltyTotal[]> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/payments/failover-penalties`, { headers })
    if (!response.ok) throw new Error('Failed to fetch failover penalties')
    return response.json()
  },

  async getAllTransactions(): Promise<import('../types').BalanceTransaction[]> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/payments/transactions`, { headers })
    if (!response.ok) throw new Error('Failed to fetch transactions')
    return response.json()
  },

  async getAllInvoices(userId?: number): Promise<import('../types').GatewayPayment[]> {
    const headers = await getAuthHeaders()
    const params = userId ? `?user_id=${userId}` : ''
    const response = await fetch(`${API_BASE_URL}/api/payments/invoices${params}`, { headers })
    if (!response.ok) throw new Error('Failed to fetch invoices')
    return response.json()
  },

  async getModelPricing(): Promise<import('../types').ModelPricingEntry[]> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/model-pricing`, { headers })
    if (!response.ok) throw new Error('Failed to fetch model pricing')
    return response.json()
  },

  async createModelPricing(data: import('../types').ModelPricingCreateRequest): Promise<import('../types').ModelPricingEntry> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/model-pricing`, {
      method: 'POST',
      headers: { ...headers, 'Content-Type': 'application/json' },
      body: JSON.stringify(data),
    })
    if (!response.ok) throw new Error((await response.text().catch(() => '')) || 'Failed to create model pricing')
    return response.json()
  },

  async updateModelPricing(id: number, data: import('../types').ModelPricingUpdateRequest): Promise<import('../types').ModelPricingEntry> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/model-pricing/id/${id}`, {
      method: 'PUT',
      headers: { ...headers, 'Content-Type': 'application/json' },
      body: JSON.stringify(data),
    })
    if (!response.ok) throw new Error((await response.text().catch(() => '')) || 'Failed to update model pricing')
    return response.json()
  },

  async deleteModelPricing(id: number): Promise<{ deleted: boolean; id: number }> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/model-pricing/id/${id}`, {
      method: 'DELETE',
      headers,
    })
    if (!response.ok) throw new Error((await response.text().catch(() => '')) || 'Failed to delete model pricing')
    return response.json()
  },

  // ── Lightning Invoice Creation ───────────────────────────────────────

  async createLightningInvoice(data: { amount_sats: number; memo?: string; expire_seconds?: number }): Promise<TopupResponse> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/lightning/invoice`, {
      method: 'POST',
      headers: { ...headers, 'Content-Type': 'application/json' },
      body: JSON.stringify(data),
    })
    if (!response.ok) throw new Error((await response.text().catch(() => '')) || 'Failed to create Lightning invoice')
    return response.json()
  },

  async createProviderInvoice(slug: string, data: { amount_sats: number; memo?: string; expire_seconds?: number }): Promise<{
    bolt11: string
    payment_hash: string
    amount_sats: number
    expires_at?: string
  }> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/providers/${slug}/lightning/invoice`, {
      method: 'POST',
      headers: { ...headers, 'Content-Type': 'application/json' },
      body: JSON.stringify(data),
    })
    if (!response.ok) throw new Error('Failed to create provider invoice')
    return response.json()
  },

  async getInvoiceStatus(paymentHash: string): Promise<{
    status: string
    payment_hash: string
    amount_sats: number
    created_at: string
    expires_at: string
  }> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/lightning/invoice/${encodeURIComponent(paymentHash)}/status`, {
      headers,
    })
    if (!response.ok) throw new Error('Failed to check invoice status')
    return response.json()
  },

  // ── Model Access Control ───────────────────────────────────────────

  async listUserModelPermissions(userId: number): Promise<UserModelPermission[]> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/users/${userId}/models`, {
      headers,
    })
    if (!response.ok) throw new Error('Failed to fetch model permissions')
    return response.json()
  },

  async createUserModelPermission(data: CreateUserModelPermission): Promise<UserModelPermission> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/users/${data.user_id}/models`, {
      method: 'POST',
      headers: { ...headers, 'Content-Type': 'application/json' },
      body: JSON.stringify(data),
    })
    if (!response.ok) throw new Error('Failed to create model permission')
    return response.json()
  },

  async deleteUserModelPermission(userId: number, model: string): Promise<DeleteUserModelPermissionResponse> {
    const headers = await getAuthHeaders()
    const response = await fetch(`${API_BASE_URL}/api/users/${userId}/models/${encodeURIComponent(model)}`, {
      method: 'DELETE',
      headers,
    })
    if (!response.ok) throw new Error('Failed to delete model permission')
    return response.json()
  },
}
