import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { firstValueFrom } from 'rxjs';
import { APP_CONFIG } from '../../../core/config/app-config';
import type { components } from '../../../core/api/generated/api';
import { PlatformBillingApiService } from './platform-billing-api.service';

type Schemas = components['schemas'];

describe('PlatformBillingApiService wire contracts', () => {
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

  it('maps the bare plan and subscription list DTOs and uses server paths', async () => {
    const api = TestBed.inject(PlatformBillingApiService);
    const http = TestBed.inject(HttpTestingController);
    const plans = firstValueFrom(api.getPlans());
    const planList: Schemas['PlanListResponse'] = {
      plans: [
        {
          id: 'p1',
          name: 'Free',
          monthly_price_cents: 0,
          token_allowance: null,
          conversation_allowance: null,
          is_default: true,
          status: 'active',
          provider_price_id: null,
        },
      ],
    };
    http.expectOne('/api/v1/platform/billing/plans').flush(planList);
    expect((await plans).data[0]).toMatchObject({ id: 'p1', providerPriceId: null });

    const subscriptions = firstValueFrom(api.getSubscriptions());
    http.expectOne('/api/v1/platform/billing/subscriptions').flush({
      subscriptions: [
        {
          tenant_id: 't1',
          tenant_name: 'Acme',
          plan_id: 'p1',
          plan_name: 'Free',
          plan_is_default: true,
          status: 'active',
          explicit: true,
        },
      ],
    });
    expect((await subscriptions).data[0]).toMatchObject({ tenantId: 't1', planId: 'p1' });
    http.verify();
  });

  it('uses the generated mutation paths and bare DTO bodies', async () => {
    const api = TestBed.inject(PlatformBillingApiService);
    const http = TestBed.inject(HttpTestingController);
    const planWire: Schemas['PlanDto'] = {
      id: 'p1',
      name: 'Free',
      monthly_price_cents: 0,
      token_allowance: null,
      conversation_allowance: null,
      is_default: true,
      status: 'active',
      provider_price_id: 'pri_1',
    };

    const status = firstValueFrom(api.updatePlanStatus('p1', 'retired'));
    const statusRequest = http.expectOne('/api/v1/platform/billing/plans/p1');
    expect(statusRequest.request.method).toBe('PATCH');
    expect(statusRequest.request.body).toEqual({ status: 'retired' });
    statusRequest.flush({ ...planWire, status: 'retired' });
    expect((await status).data.status).toBe('retired');

    const assignment = firstValueFrom(
      api.putSubscription('t1', { planId: 'p1', status: 'active' }),
    );
    const assignmentRequest = http.expectOne('/api/v1/platform/billing/tenants/t1/subscription');
    expect(assignmentRequest.request.method).toBe('PUT');
    expect(assignmentRequest.request.body).toEqual({ plan_id: 'p1', status: 'active' });
    assignmentRequest.flush({ tenant_id: 't1', plan_id: 'p1', status: 'active' });
    expect((await assignment).data.tenantId).toBe('t1');

    const linked = firstValueFrom(api.linkProviderPrice('p1', 'pri_1'));
    const linkRequest = http.expectOne('/api/v1/platform/billing/plans/p1/provider-price');
    expect(linkRequest.request.body).toEqual({ provider_price_id: 'pri_1' });
    linkRequest.flush(planWire);
    expect((await linked).data.providerPriceId).toBe('pri_1');

    const issues = firstValueFrom(api.getIssues());
    http.expectOne('/api/v1/platform/billing/issues?limit=50').flush({
      items: [
        {
          id: 'e1',
          event_id: 'evt_1',
          event_type: 'subscription.updated',
          state: 'failed',
          created_at: '2026-01-01T00:00:00Z',
          error_code: 'database_error',
        },
      ],
      next_cursor: null,
    });
    expect((await issues).data.items[0].event_id).toBe('evt_1');
    http.verify();
  });

  it('sends the generated create plan body and normalizes an omitted issue cursor', async () => {
    const api = TestBed.inject(PlatformBillingApiService);
    const http = TestBed.inject(HttpTestingController);
    const created = firstValueFrom(
      api.createPlan({ name: 'Starter', monthlyPriceCents: 1200, tokenAllowance: 5000 }),
    );
    const request = http.expectOne('/api/v1/platform/billing/plans');
    expect(request.request.method).toBe('POST');
    expect(request.request.body).toEqual({
      name: 'Starter',
      monthly_price_cents: 1200,
      token_allowance: 5000,
      conversation_allowance: undefined,
    });
    request.flush({
      id: 'p2',
      name: 'Starter',
      monthly_price_cents: 1200,
      token_allowance: 5000,
      conversation_allowance: null,
      is_default: false,
      status: 'active',
      provider_price_id: null,
    } satisfies Schemas['PlanDto']);
    await created;

    const issues = firstValueFrom(api.getIssues());
    http.expectOne('/api/v1/platform/billing/issues?limit=50').flush({
      items: [],
    } satisfies Schemas['ProviderIssueList']);
    expect((await issues).data.next_cursor).toBeNull();
    http.verify();
  });
});
