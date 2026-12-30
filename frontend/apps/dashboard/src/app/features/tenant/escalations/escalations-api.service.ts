import { HttpParams } from '@angular/common/http';
import { inject, Injectable } from '@angular/core';
import { map, Observable } from 'rxjs';
import { ApiService } from '../../../core/api/api.service';
import { ApiResponse, PaginatedResponse } from '../../../core/api/api.models';
import type { components, operations } from '../../../core/api/generated/api';
import { QueueEntry } from '../../../core/api/tenant-api.models';

type Schemas = components['schemas'];

@Injectable({ providedIn: 'root' })
export class EscalationsApiService {
  private readonly api = inject(ApiService);

  listQueue(
    query: operations['list_escalation_queue']['parameters']['query'] = {},
  ): Observable<ApiResponse<PaginatedResponse<QueueEntry>>> {
    let params = new HttpParams();
    for (const [key, value] of Object.entries(query))
      if (value !== undefined) params = params.set(key, String(value));
    return this.api.get<Schemas['QueueListResponse']>('tenant/escalations/queue', params).pipe(
      map(({ data, ...response }) => ({
        ...response,
        data: {
          items: data.data,
          nextCursor: data.pagination.nextCursor ?? null,
          hasMore: data.pagination.hasMore,
        },
      })),
    );
  }

  claim(id: string): Observable<ApiResponse<Schemas['Escalation']>> {
    return this.api.post<Schemas['Escalation']>(`tenant/escalations/${id}/claim`, {});
  }
}
