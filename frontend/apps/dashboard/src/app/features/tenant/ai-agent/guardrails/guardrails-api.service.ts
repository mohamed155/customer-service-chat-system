import { inject, Injectable } from '@angular/core';
import { Observable } from 'rxjs';
import { ApiResponse } from '../../../../core/api/api.models';
import { ApiService } from '../../../../core/api/api.service';
import { GuardrailSettings, GuardrailSettingsPayload } from '../../../../core/api/ai-agent.models';

@Injectable({ providedIn: 'root' })
export class GuardrailsApiService {
  private readonly api = inject(ApiService);

  get(): Observable<ApiResponse<GuardrailSettings>> {
    return this.api.get<GuardrailSettings>('tenant/ai/guardrails');
  }

  update(payload: GuardrailSettingsPayload): Observable<ApiResponse<GuardrailSettings>> {
    return this.api.put<GuardrailSettings>('tenant/ai/guardrails', payload);
  }
}
