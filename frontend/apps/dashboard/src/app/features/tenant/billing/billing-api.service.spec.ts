import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { firstValueFrom } from 'rxjs';
import { APP_CONFIG } from '../../../core/config/app-config';
import type { components } from '../../../core/api/generated/api';
import { BillingApiService } from './billing-api.service';

type Schemas = components['schemas'];

describe('BillingApiService wire contract', () => {
  beforeEach(() =>
    TestBed.configureTestingModule({
      providers: [
        provideHttpClient(),
        provideHttpClientTesting(),
        {
          provide: APP_CONFIG,
          useValue: { apiBaseUrl: '/api/v1', appName: 'Test', environmentName: 'test' },
        },
      ],
    }),
  );

  it('maps the bare billing overview DTO, including the pause date', async () => {
    const overviewWire: Schemas['BillingOverviewDto'] = {
      plan: {
        id: 'p1',
        name: 'Free',
        monthly_price_cents: 0,
        token_allowance: null,
        conversation_allowance: null,
        is_default: true,
        status: 'active',
        provider_price_id: null,
      },
      subscription_status: 'past_due',
      subscription_source: 'paddle',
      pause_at: '2026-02-01T00:00:00Z',
      period: { start: '2026-01-01T00:00:00Z', end: '2026-02-01T00:00:00Z' },
      usage: {
        tokens: { used: 1, allowance: null, percent: null, state: 'normal' },
        conversations: { used: 1, allowance: null, percent: null, state: 'normal' },
      },
      ai_paused: false,
      ai_paused_reason: null,
      plan_purchasable: false,
    };
    const result = firstValueFrom(TestBed.inject(BillingApiService).getOverview());
    TestBed.inject(HttpTestingController)
      .expectOne('/api/v1/tenant/billing/overview')
      .flush(overviewWire);
    const overview = (await result).data;
    expect(overview.subscriptionStatus).toBe('past_due');
    expect(overview.pauseAt?.toISOString()).toBe('2026-02-01T00:00:00.000Z');
    TestBed.inject(HttpTestingController).verify();
  });
});
