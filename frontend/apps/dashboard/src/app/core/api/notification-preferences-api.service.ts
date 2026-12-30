import { inject, Injectable } from '@angular/core';
import { Observable } from 'rxjs';
import type { components } from './generated/api';
import { ApiResponse } from './api.models';
import { ApiService } from './api.service';

type Schemas = components['schemas'];
export type NotificationPreference = Schemas['PreferenceDto'];
export type NotificationPreferencesResponse = Schemas['MemberPreferencesResponse'];
export type NotificationDefaultsResponse = Schemas['TenantDefaultsResponse'];
export type NotificationPreferenceChange = Schemas['PreferenceChangeDto'];

@Injectable({ providedIn: 'root' })
export class NotificationPreferencesApiService {
  private readonly api = inject(ApiService);

  unsubscribe(token: string): Observable<ApiResponse<void>> {
    return this.api.post<void>('notification-emails/unsubscribe', {
      token,
    } satisfies Schemas['UnsubscribeBody']);
  }

  getPreferences(): Observable<ApiResponse<NotificationPreferencesResponse>> {
    return this.api.get<NotificationPreferencesResponse>('notification-preferences');
  }

  updatePreferences(
    preferences: NotificationPreferenceChange[],
  ): Observable<ApiResponse<NotificationPreferencesResponse>> {
    return this.api.put<NotificationPreferencesResponse>('notification-preferences', {
      preferences,
    } satisfies Schemas['PutMemberPreferences']);
  }

  reenableEmail(): Observable<ApiResponse<void>> {
    return this.api.post<void>('notification-preferences/email/reenable', null);
  }

  getDefaults(): Observable<ApiResponse<NotificationDefaultsResponse>> {
    return this.api.get<NotificationDefaultsResponse>('tenant/notification-defaults');
  }

  updateDefaults(
    defaults: NotificationPreferenceChange[],
  ): Observable<ApiResponse<NotificationDefaultsResponse>> {
    return this.api.put<NotificationDefaultsResponse>('tenant/notification-defaults', {
      defaults,
    } satisfies Schemas['PutTenantDefaults']);
  }
}
