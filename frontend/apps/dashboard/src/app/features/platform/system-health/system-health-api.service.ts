import { inject, Injectable } from '@angular/core';
import { map, Observable } from 'rxjs';
import { ApiResponse } from '../../../core/api/api.models';
import { ApiService } from '../../../core/api/api.service';
import type { components } from '../../../core/api/generated/api';
import { SystemHealth, systemHealthFromWire } from '../../../core/api/platform-analytics.models';

type Schemas = components['schemas'];

@Injectable({ providedIn: 'root' })
export class SystemHealthApiService {
  private readonly api = inject(ApiService);

  getHealth(): Observable<ApiResponse<SystemHealth>> {
    return this.api
      .get<Schemas['SystemHealthDto']>('/platform/health')
      .pipe(map(({ data, ...rest }) => ({ ...rest, data: systemHealthFromWire(data) })));
  }
}
