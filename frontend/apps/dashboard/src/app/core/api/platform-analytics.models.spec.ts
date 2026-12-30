import type { components } from './generated/api';
import { providerStatusFromWire, systemHealthFromWire } from './platform-analytics.models';

type Schemas = components['schemas'];

describe('platform analytics wire mappers', () => {
  it('maps omitted optional health fields and queue detail', () => {
    const wire: Schemas['SystemHealthDto'] = {
      overall: 'degraded',
      dependencies: [
        {
          name: 'queue',
          verdict: 'degraded',
          probe_ms: 12,
          detail: { kind: 'queue', pending_count: 4, stuck_retry_count: 1 },
        },
        { name: 'database', verdict: 'healthy', probe_ms: 2 },
      ],
      read_at: '2026-12-30T10:00:00Z',
    };

    expect(systemHealthFromWire(wire)).toEqual({
      overall: 'degraded',
      dependencies: [
        {
          name: 'queue',
          verdict: 'degraded',
          reason: null,
          probeMs: 12,
          detail: {
            kind: 'queue',
            pendingCount: 4,
            oldestPendingAgeSeconds: null,
            stuckRetryCount: 1,
          },
        },
        { name: 'database', verdict: 'healthy', reason: null, probeMs: 2, detail: null },
      ],
      readAt: '2026-12-30T10:00:00Z',
    });
  });

  it('maps storage detail without queue fields', () => {
    const wire: Schemas['SystemHealthDto'] = {
      overall: 'healthy',
      dependencies: [
        {
          name: 'storage',
          verdict: 'healthy',
          reason: null,
          probe_ms: 8,
          detail: { kind: 'storage', backend: 's3', s3_configured: true },
        },
      ],
      read_at: '2026-12-30T10:00:00Z',
    };

    expect(systemHealthFromWire(wire).dependencies[0].detail).toEqual({
      kind: 'storage',
      backend: 's3',
      s3Configured: true,
    });
  });

  it('maps omitted provider metrics and recent failure category to null', () => {
    const wire: Schemas['ProviderStatusDto'] = {
      window: { from: '2026-12-29T10:00:00Z', to: '2026-12-30T10:00:00Z', preset: '24h' },
      providers: [
        {
          provider: 'example',
          verdict: 'healthy',
          total_calls: 2,
          successes: 2,
          failures: 0,
          input_tokens: 20,
          output_tokens: 10,
          failures_by_category: {
            authentication: 0,
            rate_limited: 0,
            unavailable: 0,
            timeout: 0,
            invalid_request: 0,
          },
        },
      ],
      recent_failures: [
        {
          provider: 'example',
          model: 'model-a',
          latency_ms: 120,
          occurred_at: '2026-12-30T09:00:00Z',
        },
      ],
      generated_at: '2026-12-30T10:00:00Z',
    };

    const result = providerStatusFromWire(wire);
    expect(result.providers[0]).toEqual({
      provider: 'example',
      verdict: 'healthy',
      totalCalls: 2,
      successes: 2,
      failures: 0,
      failureRate: null,
      p50LatencyMs: null,
      p95LatencyMs: null,
      inputTokens: 20,
      outputTokens: 10,
      failuresByCategory: {
        authentication: 0,
        rateLimited: 0,
        unavailable: 0,
        timeout: 0,
        invalidRequest: 0,
      },
    });
    expect(result.recentFailures[0].errorCategory).toBeNull();
  });
});
