import { HttpParams } from '@angular/common/http';
import { inject, Injectable } from '@angular/core';
import { map, Observable } from 'rxjs';
import { ApiResponse } from '../../../core/api/api.models';
import { ApiService } from '../../../core/api/api.service';
import type { components } from '../../../core/api/generated/api';
import {
  PlatformPlan,
  platformPlansFromWire,
  PlatformSubscriptionRow,
  platformSubscriptionsFromWire,
} from '../../../core/api/tenant-api.models';

type Schemas = components['schemas'];

export interface CreatePlanInput {
  readonly name: string;
  readonly monthlyPriceCents: number;
  readonly tokenAllowance?: number | null;
  readonly conversationAllowance?: number | null;
}

export interface PutSubscriptionInput {
  readonly planId: string;
  readonly status: string;
}

export type ProviderIssue = Schemas['ProviderIssue'];
export type ProviderIssueList = Schemas['ProviderIssueList'] & { next_cursor: string | null };

@Injectable({ providedIn: 'root' })
export class PlatformBillingApiService {
  private readonly api = inject(ApiService);

  getPlans(): Observable<ApiResponse<PlatformPlan[]>> {
    return this.api
      .get<Schemas['PlanListResponse']>('/platform/billing/plans')
      .pipe(map(({ data, ...rest }) => ({ ...rest, data: platformPlansFromWire(data.plans) })));
  }

  createPlan(req: CreatePlanInput): Observable<ApiResponse<PlatformPlan>> {
    const body: Schemas['CreatePlanRequest'] = {
      name: req.name,
      monthly_price_cents: req.monthlyPriceCents,
      token_allowance: req.tokenAllowance,
      conversation_allowance: req.conversationAllowance,
    };
    return this.api
      .post<Schemas['PlanDto']>('/platform/billing/plans', body)
      .pipe(map(({ data, ...rest }) => ({ ...rest, data: platformPlansFromWire([data])[0] })));
  }

  updatePlanStatus(planId: string, status: string): Observable<ApiResponse<PlatformPlan>> {
    const body: Schemas['UpdatePlanRequest'] = { status };
    return this.api
      .patch<Schemas['PlanDto']>(`/platform/billing/plans/${planId}`, body)
      .pipe(map(({ data, ...rest }) => ({ ...rest, data: platformPlansFromWire([data])[0] })));
  }

  getSubscriptions(): Observable<ApiResponse<PlatformSubscriptionRow[]>> {
    return this.api
      .get<Schemas['SubscriptionListResponse']>('/platform/billing/subscriptions')
      .pipe(
        map(({ data, ...rest }) => ({
          ...rest,
          data: platformSubscriptionsFromWire(data.subscriptions),
        })),
      );
  }

  putSubscription(
    tenantId: string,
    req: PutSubscriptionInput,
  ): Observable<ApiResponse<{ tenantId: string; planId: string; status: string }>> {
    const body: Schemas['PutSubscriptionRequest'] = {
      plan_id: req.planId,
      status: req.status,
    };
    return this.api
      .put<Schemas['SubscriptionDto']>(`/platform/billing/tenants/${tenantId}/subscription`, body)
      .pipe(
        map(({ data, ...rest }) => ({
          ...rest,
          data: {
            tenantId: data.tenant_id,
            planId: data.plan_id,
            status: data.status,
          },
        })),
      );
  }

  linkProviderPrice(
    planId: string,
    providerPriceId: string,
  ): Observable<ApiResponse<PlatformPlan>> {
    const body: Schemas['ProviderPriceRequest'] = { provider_price_id: providerPriceId };
    return this.api
      .put<Schemas['PlanDto']>(`/platform/billing/plans/${planId}/provider-price`, body)
      .pipe(map(({ data, ...rest }) => ({ ...rest, data: platformPlansFromWire([data])[0] })));
  }

  getIssues(cursor?: string): Observable<ApiResponse<ProviderIssueList>> {
    let params = new HttpParams().set('limit', '50');
    if (cursor) params = params.set('cursor', cursor);
    return this.api.get<Schemas['ProviderIssueList']>('/platform/billing/issues', params).pipe(
      map(({ data, ...rest }) => ({
        ...rest,
        data: { ...data, next_cursor: data.next_cursor ?? null },
      })),
    );
  }

  retryIssue(id: string): Observable<ApiResponse<void>> {
    return this.api.post<void>(`/platform/billing/events/${id}/retry`, {});
  }
}
