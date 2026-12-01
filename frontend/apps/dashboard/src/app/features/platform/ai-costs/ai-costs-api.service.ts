import { HttpParams } from '@angular/common/http';
import { inject, Injectable } from '@angular/core';
import { Observable } from 'rxjs';
import { ApiResponse } from '../../../core/api/api.models';
import { ApiService } from '../../../core/api/api.service';
import type { components } from '../../../core/api/generated/api';

export type AiCostReport = components['schemas']['AiCostAnalyticsDto'];
export type AiCostRow = components['schemas']['AiCostAnalyticsRow'];
export type ModelPrice = components['schemas']['ModelPriceView'];
export type CreateModelPrice = components['schemas']['CreateModelPrice'];

@Injectable({ providedIn: 'root' })
export class AiCostsApiService {
  private readonly api = inject(ApiService);

  listPrices(): Observable<ApiResponse<components['schemas']['ModelPriceList']>> {
    return this.api.get<components['schemas']['ModelPriceList']>('/platform/ai/prices');
  }

  createPrice(body: CreateModelPrice): Observable<ApiResponse<ModelPrice>> {
    return this.api.post<components['schemas']['ModelPriceView']>('/platform/ai/prices', body);
  }

  getReport(
    from: string,
    to: string,
    grouping: 'day' | 'month',
  ): Observable<ApiResponse<AiCostReport>> {
    const params = new HttpParams()
      .set('from', from)
      .set('to', to)
      .set('grouping', grouping)
      .set('limit', '500');
    return this.api.get<components['schemas']['AiCostAnalyticsDto']>(
      '/platform/analytics/ai-costs',
      params,
    );
  }
}
