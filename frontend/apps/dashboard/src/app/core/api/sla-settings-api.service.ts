import { inject, Injectable } from '@angular/core';
import { Observable } from 'rxjs';
import { ApiResponse } from './api.models';
import { ApiService } from './api.service';
import type { components } from './generated/api';

type Schemas = components['schemas'];
export type SlaSettings = Schemas['SlaSettings'];

@Injectable({ providedIn: 'root' })
export class SlaSettingsApiService {
  private readonly api = inject(ApiService);

  get(): Observable<ApiResponse<SlaSettings>> {
    return this.api.get<SlaSettings>('tenant/sla');
  }

  update(settings: SlaSettings): Observable<ApiResponse<SlaSettings>> {
    return this.api.put<SlaSettings>('tenant/sla', settings);
  }
}
