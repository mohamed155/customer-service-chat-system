import type { components } from './generated/api';

type Schemas = components['schemas'];

export interface PlatformSummary {
  range: { from: string; to: string };
  tenants: {
    total: number;
    active: number;
    suspended: number;
    createdInRange: number;
  };
  activeConversations: number;
  aiUsage: {
    totalCalls: number;
    successfulCalls: number;
    failedCalls: number;
    inputTokens: number;
    outputTokens: number;
  };
  generatedAt: string;
}

export function platformSummaryFromWire(wire: Schemas['PlatformUsageSummaryDto']): PlatformSummary {
  return {
    range: wire.range,
    tenants: {
      total: wire.tenants.total,
      active: wire.tenants.active,
      suspended: wire.tenants.suspended,
      createdInRange: wire.tenants.created_in_range,
    },
    activeConversations: wire.active_conversations,
    aiUsage: {
      totalCalls: wire.ai_usage.total_calls,
      successfulCalls: wire.ai_usage.successful_calls,
      failedCalls: wire.ai_usage.failed_calls,
      inputTokens: wire.ai_usage.input_tokens,
      outputTokens: wire.ai_usage.output_tokens,
    },
    generatedAt: wire.generated_at,
  };
}

export interface SystemHealth {
  overall: Schemas['HealthVerdict'];
  dependencies: {
    name: string;
    verdict: Schemas['HealthVerdict'];
    reason: string | null;
    probeMs: number;
    detail: {
      kind: 'queue' | 'storage';
      pendingCount?: number;
      oldestPendingAgeSeconds?: number | null;
      stuckRetryCount?: number;
      backend?: string;
      s3Configured?: boolean;
    } | null;
  }[];
  readAt: string;
}

export function systemHealthFromWire(wire: Schemas['SystemHealthDto']): SystemHealth {
  return {
    overall: wire.overall,
    dependencies: wire.dependencies.map((dependency) => ({
      name: dependency.name,
      verdict: dependency.verdict,
      reason: dependency.reason ?? null,
      probeMs: dependency.probe_ms,
      detail: dependency.detail
        ? dependency.detail.kind === 'queue'
          ? {
              kind: dependency.detail.kind,
              pendingCount: dependency.detail.pending_count,
              oldestPendingAgeSeconds: dependency.detail.oldest_pending_age_seconds ?? null,
              stuckRetryCount: dependency.detail.stuck_retry_count,
            }
          : {
              kind: dependency.detail.kind,
              backend: dependency.detail.backend,
              s3Configured: dependency.detail.s3_configured,
            }
        : null,
    })),
    readAt: wire.read_at,
  };
}

export interface ProviderStatus {
  window: { from: string; to: string; preset: string };
  providers: {
    provider: string;
    verdict: Schemas['ProviderVerdict'];
    totalCalls: number;
    successes: number;
    failures: number;
    failureRate: number | null;
    p50LatencyMs: number | null;
    p95LatencyMs: number | null;
    inputTokens: number;
    outputTokens: number;
    failuresByCategory: {
      authentication: number;
      rateLimited: number;
      unavailable: number;
      timeout: number;
      invalidRequest: number;
    };
  }[];
  recentFailures: {
    provider: string;
    model: string;
    errorCategory: string | null;
    latencyMs: number;
    occurredAt: string;
  }[];
  generatedAt: string;
}

export function providerStatusFromWire(wire: Schemas['ProviderStatusDto']): ProviderStatus {
  return {
    window: wire.window,
    providers: wire.providers.map((provider) => ({
      provider: provider.provider,
      verdict: provider.verdict,
      totalCalls: provider.total_calls,
      successes: provider.successes,
      failures: provider.failures,
      failureRate: provider.failure_rate ?? null,
      p50LatencyMs: provider.p50_latency_ms ?? null,
      p95LatencyMs: provider.p95_latency_ms ?? null,
      inputTokens: provider.input_tokens,
      outputTokens: provider.output_tokens,
      failuresByCategory: {
        authentication: provider.failures_by_category.authentication,
        rateLimited: provider.failures_by_category.rate_limited,
        unavailable: provider.failures_by_category.unavailable,
        timeout: provider.failures_by_category.timeout,
        invalidRequest: provider.failures_by_category.invalid_request,
      },
    })),
    recentFailures: wire.recent_failures.map((failure) => ({
      provider: failure.provider,
      model: failure.model,
      errorCategory: failure.error_category ?? null,
      latencyMs: failure.latency_ms,
      occurredAt: failure.occurred_at,
    })),
    generatedAt: wire.generated_at,
  };
}
