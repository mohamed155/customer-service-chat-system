import { HttpParams } from '@angular/common/http';
import { inject, Injectable } from '@angular/core';
import { Observable } from 'rxjs';
import { map } from 'rxjs/operators';
import { ApiService } from '../../../../core/api/api.service';
import { ApiResponse } from '../../../../core/api/api.models';
import type { components } from '../../../../core/api/generated/api';
import {
  PromptBootstrapResponse,
  PromptSavePayload,
  PromptSaveResponse,
  PromptVersionDetail,
  PromptVersionListResponse,
  RestorePayload,
  promptBootstrapResponseFromWire,
  promptSaveResponseFromWire,
  promptVersionDetailFromWire,
  promptVersionListResponseFromWire,
} from '../../../../core/api/ai-agent.models';

type Schemas = components['schemas'];

@Injectable({ providedIn: 'root' })
export class PromptApiService {
  private readonly api = inject(ApiService);

  getPrompt(): Observable<ApiResponse<PromptBootstrapResponse>> {
    return this.api
      .get<Schemas['PromptBootstrapResponse']>('tenant/ai/agent/prompt')
      .pipe(
        map((response) => ({ ...response, data: promptBootstrapResponseFromWire(response.data) })),
      );
  }

  savePrompt(payload: PromptSavePayload): Observable<ApiResponse<PromptSaveResponse>> {
    return this.api
      .put<Schemas['PromptSaveResponse']>('tenant/ai/agent/prompt', payload)
      .pipe(map((response) => ({ ...response, data: promptSaveResponseFromWire(response.data) })));
  }

  listVersions(
    limit?: number,
    before?: number,
  ): Observable<ApiResponse<PromptVersionListResponse>> {
    let params = new HttpParams();
    if (limit !== undefined) params = params.set('limit', String(limit));
    if (before !== undefined) params = params.set('before', String(before));
    return this.api
      .get<Schemas['PromptVersionListResponse']>('tenant/ai/agent/prompt/versions', params)
      .pipe(
        map((response) => ({
          ...response,
          data: promptVersionListResponseFromWire(response.data),
        })),
      );
  }

  getVersion(versionNumber: number): Observable<ApiResponse<PromptVersionDetail>> {
    return this.api
      .get<Schemas['PromptVersionDetailResponse']>(
        `tenant/ai/agent/prompt/versions/${versionNumber}`,
      )
      .pipe(map((response) => ({ ...response, data: promptVersionDetailFromWire(response.data) })));
  }

  restoreVersion(
    versionNumber: number,
    baseVersion: number,
  ): Observable<ApiResponse<PromptSaveResponse>> {
    const payload: RestorePayload = { baseVersion };
    return this.api
      .post<Schemas['PromptSaveResponse']>(
        `tenant/ai/agent/prompt/versions/${versionNumber}/restore`,
        payload,
      )
      .pipe(map((response) => ({ ...response, data: promptSaveResponseFromWire(response.data) })));
  }
}
