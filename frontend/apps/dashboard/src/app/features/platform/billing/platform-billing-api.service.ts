import { HttpParams } from '@angular/common/http';
import { inject, Injectable } from '@angular/core';
import { map, Observable } from 'rxjs';
import { ApiResponse } from '../../../core/api/api.models';
import { ApiService } from '../../../core/api/api.service';
import type { components } from '../../../core/api/generated/api';
import {
  PlatformPlan,
  PlatformPlanWire,
  platformPlansFromWire,
  PlatformSubscriptionRow,
  platformSubscriptionsFromWire,
} from '../../../core/api/tenant-api.models';

export interface CreatePlanRequest {
  readonly name: string;
  readonly monthlyPriceCents: number;
  readonly tokenAllowance?: number | null;
  readonly conversationAllowance?: number | null;
  readonly isDefault?: boolean;
}

export interface PutSubscriptionRequest {
  readonly planId: string;
  readonly status: string;
}

export type ProviderIssue = components['schemas']['ProviderIssue'];
export type ProviderIssueList = components['schemas']['ProviderIssueList'];

@Injectable({ providedIn: 'root' })
export class PlatformBillingApiService {
  private readonly api = inject(ApiService);

  getPlans(): Observable<ApiResponse<PlatformPlan[]>> {
    return this.api
      .get<components['schemas']['PlanListResponse']>('/platform/billing/plans')
      .pipe(map(({ data, ...rest }) => ({ ...rest, data: platformPlansFromWire(data.plans) })));
  }

  createPlan(req: CreatePlanRequest): Observable<ApiResponse<PlatformPlan>> {
    const body = {
      name: req.name,
      monthly_price_cents: req.monthlyPriceCents,
      ...(req.tokenAllowance !== undefined ? { token_allowance: req.tokenAllowance } : {}),
      ...(req.conversationAllowance !== undefined
        ? { conversation_allowance: req.conversationAllowance }
        : {}),
      ...(req.isDefault !== undefined ? { is_default: req.isDefault } : {}),
    };
    return this.api
      .post<PlatformPlanWire>('/platform/billing/plans', body)
      .pipe(map(({ data, ...rest }) => ({ ...rest, data: platformPlansFromWire([data])[0] })));
  }

  updatePlanStatus(planId: string, status: string): Observable<ApiResponse<PlatformPlan>> {
    return this.api
      .patch<PlatformPlanWire>(`/platform/billing/plans/${planId}`, { status })
      .pipe(map(({ data, ...rest }) => ({ ...rest, data: platformPlansFromWire([data])[0] })));
  }

  getSubscriptions(): Observable<ApiResponse<PlatformSubscriptionRow[]>> {
    return this.api
      .get<components['schemas']['SubscriptionListResponse']>('/platform/billing/subscriptions')
      .pipe(
        map(({ data, ...rest }) => ({
          ...rest,
          data: platformSubscriptionsFromWire(data.subscriptions),
        })),
      );
  }

  putSubscription(
    tenantId: string,
    req: PutSubscriptionRequest,
  ): Observable<ApiResponse<{ tenantId: string; planId: string; status: string }>> {
    const body = {
      plan_id: req.planId,
      status: req.status,
    };
    return this.api
      .put<components['schemas']['SubscriptionDto']>(
        `/platform/billing/tenants/${tenantId}/subscription`,
        body,
      )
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
    return this.api
      .put<PlatformPlanWire>(`/platform/billing/plans/${planId}/provider-price`, {
        provider_price_id: providerPriceId,
      })
      .pipe(map(({ data, ...rest }) => ({ ...rest, data: platformPlansFromWire([data])[0] })));
  }

  getIssues(cursor?: string): Observable<ApiResponse<ProviderIssueList>> {
    let params = new HttpParams().set('limit', '50');
    if (cursor) params = params.set('cursor', cursor);
    return this.api.get<ProviderIssueList>('/platform/billing/issues', params);
  }

  retryIssue(id: string): Observable<ApiResponse<void>> {
    return this.api.post<void>(`/platform/billing/events/${id}/retry`, {});
  }
}
