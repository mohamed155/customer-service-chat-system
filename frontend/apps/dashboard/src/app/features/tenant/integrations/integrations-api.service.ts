import { HttpParams } from '@angular/common/http';
import { inject, Injectable } from '@angular/core';
import { map, Observable } from 'rxjs';
import type { components } from '../../../core/api/generated/api';
import { ApiResponse } from '../../../core/api/api.models';
import { ApiService } from '../../../core/api/api.service';
import {
  IntegrationDetail,
  integrationDetailFromWire,
  IntegrationEventList,
  integrationEventListFromWire,
  IntegrationList,
  integrationListFromWire,
} from '../../../core/api/integration.models';

type Schemas = components['schemas'];

@Injectable({ providedIn: 'root' })
export class IntegrationsApiService {
  private readonly api = inject(ApiService);

  list(): Observable<ApiResponse<IntegrationList>> {
    return this.api.get<Schemas['IntegrationListResponse']>('/tenant/integrations').pipe(
      map(({ data, ...response }) => ({
        ...response,
        data: integrationListFromWire(data),
      })),
    );
  }

  detail(slug: string): Observable<ApiResponse<IntegrationDetail>> {
    return this.api.get<Schemas['IntegrationDetailDto']>(`/tenant/integrations/${slug}`).pipe(
      map(({ data, ...response }) => ({
        ...response,
        data: integrationDetailFromWire(data),
      })),
    );
  }

  connect(
    slug: string,
    body: Schemas['ConnectPayload'],
  ): Observable<ApiResponse<IntegrationDetail>> {
    return this.api
      .post<Schemas['IntegrationDetailDto']>(`/tenant/integrations/${slug}/connect`, body)
      .pipe(
        map(({ data, ...response }) => ({
          ...response,
          data: integrationDetailFromWire(data),
        })),
      );
  }

  updateConfig(
    slug: string,
    body: Schemas['UpdateConfigPayload'],
  ): Observable<ApiResponse<IntegrationDetail>> {
    return this.api
      .put<Schemas['IntegrationDetailDto']>(`/tenant/integrations/${slug}/config`, body)
      .pipe(
        map(({ data, ...response }) => ({
          ...response,
          data: integrationDetailFromWire(data),
        })),
      );
  }

  disconnect(slug: string): Observable<ApiResponse<IntegrationDetail>> {
    return this.api
      .post<Schemas['IntegrationDetailDto']>(`/tenant/integrations/${slug}/disconnect`, {})
      .pipe(
        map(({ data, ...response }) => ({
          ...response,
          data: integrationDetailFromWire(data),
        })),
      );
  }

  events(slug: string, cursor: string | null): Observable<ApiResponse<IntegrationEventList>> {
    const params = cursor ? new HttpParams().set('cursor', cursor) : undefined;
    return this.api
      .get<Schemas['IntegrationEventListResponse']>(`/tenant/integrations/${slug}/events`, params)
      .pipe(
        map(({ data, ...response }) => ({
          ...response,
          data: integrationEventListFromWire(data),
        })),
      );
  }
}
