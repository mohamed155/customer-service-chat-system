import { HttpParams } from '@angular/common/http';
import { inject, Injectable } from '@angular/core';
import { map, Observable } from 'rxjs';
import { ApiResponse } from './api.models';
import { ApiService } from './api.service';
import type { components, operations } from './generated/api';
import {
  AnalyticsSummary,
  analyticsSummaryFromWire,
  AnalyticsTimeseries,
  analyticsTimeseriesFromWire,
  SlaBreachAnalytics,
} from './tenant-api.models';

type Schemas = components['schemas'];
type AnalyticsQuery = NonNullable<operations['get_analytics_summary']['parameters']['query']>;
type AnalyticsRequest = Omit<AnalyticsQuery, 'channel'> & { channel?: string | null };
type SlaBreachQuery = NonNullable<operations['get_sla_breach_analytics']['parameters']['query']>;

@Injectable({ providedIn: 'root' })
export class AnalyticsApiService {
  private readonly api = inject(ApiService);

  getSummary(query: AnalyticsRequest = {}): Observable<ApiResponse<AnalyticsSummary>> {
    return this.api
      .get<Schemas['AnalyticsSummaryDto']>('/tenant/analytics/summary', this.buildParams(query))
      .pipe(map(({ data, ...rest }) => ({ ...rest, data: analyticsSummaryFromWire(data) })));
  }

  getTimeseries(query: AnalyticsRequest = {}): Observable<ApiResponse<AnalyticsTimeseries>> {
    return this.api
      .get<Schemas['AnalyticsTimeseriesDto']>(
        '/tenant/analytics/timeseries',
        this.buildParams(query),
      )
      .pipe(map(({ data, ...rest }) => ({ ...rest, data: analyticsTimeseriesFromWire(data) })));
  }

  getSlaBreachAnalytics(query: SlaBreachQuery = {}): Observable<ApiResponse<SlaBreachAnalytics>> {
    return this.api.get<Schemas['SlaBreachAnalytics']>(
      '/tenant/analytics/sla-breaches',
      this.buildParams(query),
    );
  }

  private buildParams(query: AnalyticsRequest | SlaBreachQuery): HttpParams | undefined {
    let params = new HttpParams();
    let hasParam = false;
    if (query.from) {
      params = params.set('from', query.from);
      hasParam = true;
    }
    if (query.to) {
      params = params.set('to', query.to);
      hasParam = true;
    }
    if ('channel' in query && query.channel) {
      params = params.set('channel', query.channel);
      hasParam = true;
    }
    return hasParam ? params : undefined;
  }
}
