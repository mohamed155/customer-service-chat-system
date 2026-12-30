import { HttpParams } from '@angular/common/http';
import { inject, Injectable } from '@angular/core';
import { map, Observable } from 'rxjs';
import { ApiResponse } from '../../../core/api/api.models';
import { ApiService } from '../../../core/api/api.service';
import type { components, operations } from '../../../core/api/generated/api';
import { AuditList, auditListFromWire } from '../../../core/api/tenant-api.models';

type Schemas = components['schemas'];
type AuditQuery = NonNullable<operations['list_platform_audit_logs']['parameters']['query']>;

@Injectable({ providedIn: 'root' })
export class PlatformAuditLogsApiService {
  private readonly api = inject(ApiService);

  list(query: {
    cursor?: string | null;
    from?: string;
    to?: string;
    category?: string | null;
    actorId?: string | null;
    tenantId?: string | null;
  }): Observable<ApiResponse<AuditList>> {
    const params: AuditQuery = {
      cursor: query.cursor ?? undefined,
      from: query.from,
      to: query.to,
      category: query.category ?? undefined,
      actor_id: query.actorId ?? undefined,
      tenant_id: query.tenantId ?? undefined,
    };
    return this.api
      .get<Schemas['AuditListResponse']>('/platform/audit-logs', this.buildParams(params))
      .pipe(
        map(({ data, ...response }) => ({
          ...response,
          data: auditListFromWire(data),
        })),
      );
  }

  private buildParams(query: AuditQuery): HttpParams | undefined {
    let params = new HttpParams();
    let hasParam = false;
    for (const [key, value] of Object.entries(query)) {
      if (value !== null && value !== undefined && value !== '') {
        params = params.set(key, String(value));
        hasParam = true;
      }
    }
    return hasParam ? params : undefined;
  }
}
