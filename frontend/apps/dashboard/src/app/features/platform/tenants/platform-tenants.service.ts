import { inject, Injectable } from '@angular/core';
import { map, Observable } from 'rxjs';
import { ApiResponse, PaginatedResponse } from '../../../core/api/api.models';
import type { components } from '../../../core/api/generated/api';
import { ApiService } from '../../../core/api/api.service';
import {
  CreateTenantPayload,
  platformTenantDetailFromWire,
  platformTenantSummaryFromWire,
  PlatformTenantDetail,
  PlatformTenantSummary,
  TenantDirectoryQuery,
  UpdateTenantPayload,
} from '../../../core/api/tenant-api.models';
type Schemas = components['schemas'];

@Injectable({ providedIn: 'root' })
export class PlatformTenantsService {
  private readonly api = inject(ApiService);

  list(
    params: TenantDirectoryQuery = {},
  ): Observable<ApiResponse<PaginatedResponse<PlatformTenantSummary>>> {
    return this.api
      .list<Schemas['Page_TenantSummary']['items'][number]>('/platform/tenants', params)
      .pipe(
        map(({ data, ...metadata }) => ({
          ...metadata,
          data: {
            items: data.items.map(platformTenantSummaryFromWire),
            nextCursor: data.nextCursor ?? null,
            hasMore: data.hasMore,
          },
        })),
      );
  }

  get(id: string): Observable<ApiResponse<PlatformTenantDetail>> {
    return this.api
      .get<Schemas['PlatformTenantDetail']>(`/platform/tenants/${id}`)
      .pipe(
        map(({ data, ...metadata }) => ({ ...metadata, data: platformTenantDetailFromWire(data) })),
      );
  }

  create(payload: CreateTenantPayload): Observable<ApiResponse<PlatformTenantDetail>> {
    return this.api
      .post<Schemas['PlatformTenantDetail']>('/platform/tenants', payload)
      .pipe(
        map(({ data, ...metadata }) => ({ ...metadata, data: platformTenantDetailFromWire(data) })),
      );
  }

  update(id: string, payload: UpdateTenantPayload): Observable<ApiResponse<PlatformTenantDetail>> {
    return this.api
      .patch<Schemas['PlatformTenantDetail']>(`/platform/tenants/${id}`, payload)
      .pipe(
        map(({ data, ...metadata }) => ({ ...metadata, data: platformTenantDetailFromWire(data) })),
      );
  }
}
