import { HttpClient } from '@angular/common/http';
import { inject, Injectable } from '@angular/core';
import { Observable } from 'rxjs';
import { map } from 'rxjs/operators';
import { ApiService } from '../../../core/api/api.service';
import { ApiResponse } from '../../../core/api/api.models';
import type { components } from '../../../core/api/generated/api';
import {
  AgentConfigPayload,
  AgentConfigResponse,
  AgentOptionsResponse,
  AvatarUpdateResponse,
  agentConfigResponseFromWire,
  agentOptionsResponseFromWire,
  avatarUpdateResponseFromWire,
} from '../../../core/api/ai-agent.models';
import { APP_CONFIG } from '../../../core/config/app-config';
import { noTimeout } from '../../../core/http/http-resilience';

type Schemas = components['schemas'];

@Injectable({ providedIn: 'root' })
export class AiAgentApiService {
  private readonly api = inject(ApiService);
  private readonly http = inject(HttpClient);
  private readonly config = inject(APP_CONFIG);

  getAgent(): Observable<ApiResponse<AgentConfigResponse>> {
    return this.api
      .get<Schemas['AgentConfigResponse']>('tenant/ai/agent')
      .pipe(map((response) => ({ ...response, data: agentConfigResponseFromWire(response.data) })));
  }

  saveAgent(payload: AgentConfigPayload): Observable<ApiResponse<AgentConfigResponse>> {
    return this.api
      .put<Schemas['AgentConfigResponse']>('tenant/ai/agent', payload)
      .pipe(map((response) => ({ ...response, data: agentConfigResponseFromWire(response.data) })));
  }

  getOptions(): Observable<ApiResponse<AgentOptionsResponse>> {
    return this.api
      .get<Schemas['AgentOptionsResponse']>('tenant/ai/agent/options')
      .pipe(
        map((response) => ({ ...response, data: agentOptionsResponseFromWire(response.data) })),
      );
  }

  uploadAvatar(blob: Blob, contentType: string): Observable<ApiResponse<AvatarUpdateResponse>> {
    return this.http
      .put<Schemas['AvatarUpdateResponse']>(
        `${this.config.apiBaseUrl.replace(/\/$/, '')}/tenant/ai/agent/avatar`,
        blob,
        { headers: { 'Content-Type': contentType }, observe: 'response', context: noTimeout() },
      )
      .pipe(
        map((response) => {
          if (response.body === null) throw new Error('Avatar upload returned an empty response');
          const requestId = response.headers.get('X-Request-Id');
          return {
            data: avatarUpdateResponseFromWire(response.body),
            ...(requestId ? { requestId } : {}),
          };
        }),
      );
  }

  getAvatarUrl(): string {
    return `${this.config.apiBaseUrl.replace(/\/$/, '')}/tenant/ai/agent/avatar`;
  }

  setConversationAiHandling(
    conversationId: string,
    mode: 'platform_ai' | 'human',
  ): Observable<ApiResponse<unknown>> {
    const payload: Schemas['AiHandlingPayload'] = { mode };
    return this.api.post<unknown>(`tenant/conversations/${conversationId}/ai-handling`, payload);
  }
}
