import { inject, Injectable } from '@angular/core';
import { HttpParams } from '@angular/common/http';
import { Observable } from 'rxjs';
import { ApiResponse } from './api.models';
import { ApiService } from './api.service';
import type { components } from './generated/api';

type Schemas = components['schemas'];
export type RetentionPolicy = Schemas['PolicyResponse'];
export type RetentionPolicyInput = Schemas['PolicyInput'];
export type RetentionRun = Schemas['RunView'];
export type RetentionRunPage = Schemas['RunPage'];
export type LegalHold = Schemas['LegalHoldResponse'];

@Injectable({ providedIn: 'root' })
export class RetentionApiService {
  private readonly api = inject(ApiService);

  getPolicy(): Observable<ApiResponse<RetentionPolicy>> {
    return this.api.get<RetentionPolicy>('tenant/retention');
  }

  replacePolicy(policies: RetentionPolicyInput[]): Observable<ApiResponse<RetentionPolicy>> {
    return this.api.put<RetentionPolicy>('tenant/retention', { policies });
  }

  cancelPending(changeId: string): Observable<ApiResponse<unknown>> {
    return this.api.delete<unknown>(`tenant/retention/pending/${encodeURIComponent(changeId)}`);
  }

  runs(cursor?: string): Observable<ApiResponse<RetentionRunPage>> {
    let params = new HttpParams().set('limit', '25');
    if (cursor) params = params.set('cursor', cursor);
    return this.api.get<RetentionRunPage>('tenant/retention/runs', params);
  }

  setHold(type: 'customers' | 'conversations', id: string, held: boolean, reason: string) {
    return this.api.put<LegalHold>(`tenant/${type}/${encodeURIComponent(id)}/legal-hold`, {
      held,
      ...(reason.trim() ? { reason: reason.trim() } : {}),
    });
  }
}
