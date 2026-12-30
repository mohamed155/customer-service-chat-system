import type { components } from './generated/api';
import {
  auditListFromWire,
  analyticsSummaryFromWire,
  analyticsTimeseriesFromWire,
} from './tenant-api.models';

type Schemas = components['schemas'];

describe('tenant API model mappers', () => {
  it('normalizes omitted optional analytics fields to null', () => {
    const summary: Schemas['AnalyticsSummaryDto'] = {
      range: { from: '2026-01-01', to: '2026-01-02' },
      conversation_volume: 1,
      concluded_count: 1,
      satisfaction_count: 0,
      total_tokens: 0,
      unattributed_tokens: 0,
      channels: [],
    };
    const timeseries: Schemas['AnalyticsTimeseriesDto'] = {
      range: { from: '2026-01-01', to: '2026-01-02' },
      days: [
        {
          date: '2026-01-01',
          conversation_volume: 1,
          ai_resolved: 0,
          handed_off: 0,
          satisfaction_count: 0,
          total_tokens: 0,
        },
      ],
    };

    expect(analyticsSummaryFromWire(summary)).toMatchObject({
      channel: null,
      aiResolutionRate: null,
      handoffRate: null,
      avgFirstResponseSeconds: null,
      avgResponseSeconds: null,
      satisfactionAvg: null,
    });
    expect(analyticsTimeseriesFromWire(timeseries)).toMatchObject({
      channel: null,
      days: [{ satisfactionAvg: null }],
    });
  });

  it.each([
    [{ key: 'value' }, { key: 'value' }],
    [null, {}],
    [undefined, {}],
    [['item'], { value: ['item'] }],
    ['text', { value: 'text' }],
    [7, { value: 7 }],
  ])('preserves audit details %j', (details, expected) => {
    const response: Schemas['AuditListResponse'] = {
      data: [
        {
          id: 'entry-1',
          action: 'updated',
          category: 'settings',
          actor: { kind: 'user', is_platform_staff: false, deleted: false },
          resource_type: 'setting',
          resource_id: 'setting-1',
          details,
          created_at: '2026-01-01T00:00:00Z',
        },
      ],
      pagination: { has_more: false },
    };

    expect(auditListFromWire(response).data[0].details).toEqual(expected);
  });
});
