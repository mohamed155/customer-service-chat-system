import { inject, Injectable } from '@angular/core';
import { map, Observable } from 'rxjs';
import { ApiResponse } from '../../../core/api/api.models';
import { ApiService } from '../../../core/api/api.service';
import type { components } from '../../../core/api/generated/api';
import { WidgetInstance, widgetInstanceFromWire } from '../../../core/api/widget.models';

type Schemas = components['schemas'];

@Injectable({ providedIn: 'root' })
export class WidgetApiService {
  private readonly api = inject(ApiService);

  list(): Observable<ApiResponse<WidgetInstance[]>> {
    return this.api.get<{ data: Schemas['WidgetInstanceDto'][] }>('tenant/widgets').pipe(
      map(({ data, ...response }) => ({
        ...response,
        data: data.data.map(widgetInstanceFromWire),
      })),
    );
  }

  get(id: string): Observable<ApiResponse<WidgetInstance>> {
    return this.api
      .get<{ data: Schemas['WidgetInstanceDto'] }>(`tenant/widgets/${id}`)
      .pipe(
        map(({ data, ...response }) => ({ ...response, data: widgetInstanceFromWire(data.data) })),
      );
  }

  create(payload: Schemas['CreateWidgetInstancePayload']): Observable<ApiResponse<WidgetInstance>> {
    return this.api
      .post<{ data: Schemas['WidgetInstanceDto'] }>('tenant/widgets', payload)
      .pipe(
        map(({ data, ...response }) => ({ ...response, data: widgetInstanceFromWire(data.data) })),
      );
  }

  update(
    id: string,
    payload: Schemas['UpdateWidgetInstancePayload'],
  ): Observable<ApiResponse<WidgetInstance>> {
    return this.api
      .put<{ data: Schemas['WidgetInstanceDto'] }>(`tenant/widgets/${id}`, payload)
      .pipe(
        map(({ data, ...response }) => ({ ...response, data: widgetInstanceFromWire(data.data) })),
      );
  }

  delete(id: string): Observable<ApiResponse<void>> {
    return this.api.delete<void>(`tenant/widgets/${id}`);
  }

  getSnippet(id: string): Observable<ApiResponse<Schemas['WidgetSnippetResponse']>> {
    return this.api
      .get<{ data: Schemas['WidgetSnippetResponse'] }>(`tenant/widgets/${id}/snippet`)
      .pipe(map(({ data, ...response }) => ({ ...response, data: data.data })));
  }
}
