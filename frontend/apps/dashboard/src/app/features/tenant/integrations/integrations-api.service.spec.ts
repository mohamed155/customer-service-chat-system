import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { firstValueFrom } from 'rxjs';
import { ApiService } from '../../../core/api/api.service';
import { APP_CONFIG } from '../../../core/config/app-config';
import { IntegrationsApiService } from './integrations-api.service';

describe('IntegrationsApiService', () => {
  let http: HttpTestingController;
  let service: IntegrationsApiService;

  beforeEach(() => {
    TestBed.configureTestingModule({
      providers: [
        provideHttpClient(),
        provideHttpClientTesting(),
        { provide: APP_CONFIG, useValue: { apiBaseUrl: '/api/v1' } },
        ApiService,
        IntegrationsApiService,
      ],
    });
    http = TestBed.inject(HttpTestingController);
    service = TestBed.inject(IntegrationsApiService);
  });

  afterEach(() => http.verify());

  it('lists integrations from the list response envelope', async () => {
    const resultPromise = firstValueFrom(service.list());
    const request = http.expectOne('/api/v1/tenant/integrations');
    expect(request.request.method).toBe('GET');
    request.flush({
      data: [
        {
          slug: 'generic-webhook',
          name: 'Generic Webhook',
          description: 'Receive signed events.',
          category: 'automation',
          is_available: true,
          status: 'not_connected',
        },
      ],
    });

    await expect(resultPromise).resolves.toEqual({
      data: {
        items: [
          {
            slug: 'generic-webhook',
            name: 'Generic Webhook',
            description: 'Receive signed events.',
            category: 'automation',
            isAvailable: true,
            status: 'not_connected',
          },
        ],
      },
    });
  });

  it('reads a bare integration detail DTO', async () => {
    const resultPromise = firstValueFrom(service.detail('generic-webhook'));
    const request = http.expectOne('/api/v1/tenant/integrations/generic-webhook');
    expect(request.request.method).toBe('GET');
    request.flush(detailDto);

    await expect(resultPromise).resolves.toEqual({ data: detailModel });
  });

  it('connects with required secrets and maps a bare detail DTO', async () => {
    const body = {
      config: { endpoint: 'https://example.test/hook' },
      secrets: { signing_key: 'key' },
    };
    const resultPromise = firstValueFrom(service.connect('generic-webhook', body));
    const request = http.expectOne('/api/v1/tenant/integrations/generic-webhook/connect');
    expect(request.request.method).toBe('POST');
    expect(request.request.body).toEqual(body);
    request.flush(detailDto);

    await expect(resultPromise).resolves.toEqual({ data: detailModel });
  });

  it('updates config with optional secrets and maps a bare detail DTO', async () => {
    const body = { config: { endpoint: 'https://example.test/new-hook' } };
    const resultPromise = firstValueFrom(service.updateConfig('generic-webhook', body));
    const request = http.expectOne('/api/v1/tenant/integrations/generic-webhook/config');
    expect(request.request.method).toBe('PUT');
    expect(request.request.body).toEqual(body);
    request.flush(detailDto);

    await expect(resultPromise).resolves.toEqual({ data: detailModel });
  });

  it('disconnects with an empty object and maps a bare detail DTO', async () => {
    const resultPromise = firstValueFrom(service.disconnect('generic-webhook'));
    const request = http.expectOne('/api/v1/tenant/integrations/generic-webhook/disconnect');
    expect(request.request.method).toBe('POST');
    expect(request.request.body).toEqual({});
    request.flush(detailDto);

    await expect(resultPromise).resolves.toEqual({ data: detailModel });
  });

  it('reads events from the event list envelope and sends the cursor', async () => {
    const resultPromise = firstValueFrom(service.events('generic-webhook', 'cursor-2'));
    const request = http.expectOne(
      (candidate) =>
        candidate.url === '/api/v1/tenant/integrations/generic-webhook/events' &&
        candidate.params.get('cursor') === 'cursor-2',
    );
    expect(request.request.method).toBe('GET');
    request.flush({
      data: [
        {
          id: 'event-1',
          event_type: 'delivery_rejected',
          outcome: 'failure',
          reason: 'invalid_signature',
          actor_membership_id: 'membership-1',
          created_at: '2026-12-30T10:00:00Z',
        },
      ],
      pagination: { next_cursor: 'cursor-3', has_more: true },
    });

    await expect(resultPromise).resolves.toEqual({
      data: {
        data: [
          {
            id: 'event-1',
            eventType: 'delivery_rejected',
            outcome: 'failure',
            reason: 'invalid_signature',
            actorMembershipId: 'membership-1',
            createdAt: '2026-12-30T10:00:00Z',
          },
        ],
        pagination: { nextCursor: 'cursor-3', hasMore: true },
      },
    });
  });
});

const detailDto = {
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
};

const detailModel = {
  slug: 'generic-webhook',
  name: 'Generic Webhook',
  description: 'Receive signed events.',
  category: 'automation',
  isAvailable: true,
  status: 'connected',
  configSchema: [{ key: 'endpoint', label: 'Endpoint', kind: 'text', required: true }],
  connection: {
    config: { endpoint: 'https://example.test/hook' },
    secrets: [{ fieldKey: 'signing_key', hint: '••••1234' }],
    webhookUrl: null,
    connectedAt: '2026-12-30T10:00:00Z',
    disconnectedAt: null,
  },
};
