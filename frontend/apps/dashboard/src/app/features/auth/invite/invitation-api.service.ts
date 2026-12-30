import { inject, Injectable } from '@angular/core';
import { map, Observable } from 'rxjs';
import type { components } from '../../../core/api/generated/api';
import { ApiResponse } from '../../../core/api/api.models';
import { ApiService } from '../../../core/api/api.service';
import {
  InvitationPreview,
  invitationPreviewFromWire,
  meFromWire,
  MeResponse,
} from '../../../core/api/tenant-api.models';

type Schemas = components['schemas'];

/** The two calls an invited person makes before they have a session: look at, then accept. */
@Injectable({ providedIn: 'root' })
export class InvitationApiService {
  private readonly api = inject(ApiService);

  previewInvitation(token: string): Observable<ApiResponse<InvitationPreview>> {
    return this.api
      .get<Schemas['PreviewInvitationResponse']>(`invitations/${token}`)
      .pipe(
        map(({ data, ...response }) => ({ ...response, data: invitationPreviewFromWire(data) })),
      );
  }

  acceptInvitation(
    token: string,
    payload: Schemas['AcceptInvitationPayload'],
  ): Observable<ApiResponse<MeResponse>> {
    return this.api
      .post<Schemas['MeResponse']>(`invitations/${token}/accept`, payload)
      .pipe(map(({ data, ...response }) => ({ ...response, data: meFromWire(data) })));
  }
}
