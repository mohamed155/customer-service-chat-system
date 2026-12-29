import {
  integrationConfigFieldFromWire,
  integrationDetailFromWire,
  integrationEventListFromWire,
} from './integration.models';

describe('integration API models', () => {
  it('maps omitted nullable detail fields to null', () => {
    const detail = integrationDetailFromWire({
      slug: 'generic-webhook',
      name: 'Generic Webhook',
      description: 'Receive signed events.',
      category: 'automation',
      is_available: true,
      status: 'connected',
      config_schema: [{ key: 'endpoint', label: 'Endpoint', kind: 'text', required: true }],
      connection: {
        config: { endpoint: 'https://example.test/hook' },
        secrets: [{ field_key: 'signing_key', hint: '••••1234' }],
        connected_at: '2026-12-30T10:00:00Z',
      },
    });

    expect(detail.connection).toEqual({
      config: { endpoint: 'https://example.test/hook' },
      secrets: [{ fieldKey: 'signing_key', hint: '••••1234' }],
      webhookUrl: null,
      connectedAt: '2026-12-30T10:00:00Z',
      disconnectedAt: null,
    });
  });

  it('maps omitted nullable event fields and cursor to null', () => {
    const events = integrationEventListFromWire({
      data: [
        {
          id: 'event-1',
          event_type: 'delivery_rejected',
          outcome: 'failure',
          created_at: '2026-12-30T10:00:00Z',
        },
      ],
      pagination: { has_more: false },
    });

    expect(events).toEqual({
      data: [
        {
          id: 'event-1',
          eventType: 'delivery_rejected',
          outcome: 'failure',
          reason: null,
          actorMembershipId: null,
          createdAt: '2026-12-30T10:00:00Z',
        },
      ],
      pagination: { nextCursor: null, hasMore: false },
    });
  });

  it('narrows unknown config field kinds to secret', () => {
    expect(
      integrationConfigFieldFromWire({
        key: 'access_token',
        label: 'Access token',
        kind: 'password',
        required: true,
      }),
    ).toEqual({ key: 'access_token', label: 'Access token', kind: 'secret', required: true });
    expect(
      integrationConfigFieldFromWire({
        key: 'endpoint',
        label: 'Endpoint',
        kind: 'text',
        required: true,
      }).kind,
    ).toBe('text');
  });
});
