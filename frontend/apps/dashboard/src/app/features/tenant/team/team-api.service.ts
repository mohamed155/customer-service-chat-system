import { HttpParams } from '@angular/common/http';
import { inject, Injectable } from '@angular/core';
import { map, Observable } from 'rxjs';
import type { components } from '../../../core/api/generated/api';
import { ApiResponse, PaginatedResponse } from '../../../core/api/api.models';
import { ApiService } from '../../../core/api/api.service';
import {
  CreateInvitationResponse,
  InvitationDeliveryResponse,
  InvitationQuery,
  invitationDeliveryFromWire,
  invitationFromWire,
  createInvitationFromWire,
  Skill,
  skillFromWire,
  TeamMember,
  TeamMemberQuery,
  teamMemberFromWire,
  TenantInvitation,
} from '../../../core/api/tenant-api.models';

type Schemas = components['schemas'];

@Injectable({ providedIn: 'root' })
export class TeamApiService {
  private readonly api = inject(ApiService);

  getMembers(query: TeamMemberQuery = {}): Observable<ApiResponse<PaginatedResponse<TeamMember>>> {
    return this.api
      .get<Schemas['Page_TeamMemberWithSkills']>('tenant/members', this.params(query))
      .pipe(
        map(({ data, ...response }) => ({
          ...response,
          data: {
            items: data.items.map(teamMemberFromWire),
            nextCursor: data.nextCursor ?? null,
            hasMore: data.hasMore,
          },
        })),
      );
  }

  patchMember(
    id: string,
    payload: Schemas['UpdateMemberPayload'],
  ): Observable<ApiResponse<TeamMember>> {
    return this.api
      .patch<Schemas['TeamMemberResponse']>(`tenant/members/${id}`, payload)
      .pipe(map(({ data, ...response }) => ({ ...response, data: teamMemberFromWire(data) })));
  }

  getInvitations(
    query: InvitationQuery = {},
  ): Observable<ApiResponse<PaginatedResponse<TenantInvitation>>> {
    return this.api
      .get<Schemas['Page_InvitationListItem']>('tenant/members/invitations', this.params(query))
      .pipe(
        map(({ data, ...response }) => ({
          ...response,
          data: {
            items: data.items.map(invitationFromWire),
            nextCursor: data.nextCursor ?? null,
            hasMore: data.hasMore,
          },
        })),
      );
  }

  createInvitation(
    payload: Schemas['CreateInvitationPayload'],
  ): Observable<ApiResponse<CreateInvitationResponse>> {
    return this.api
      .post<Schemas['CreateInvitationResponse']>('tenant/members/invitations', payload)
      .pipe(
        map(({ data, ...response }) => ({ ...response, data: createInvitationFromWire(data) })),
      );
  }

  getInvitationDelivery(id: string): Observable<ApiResponse<InvitationDeliveryResponse>> {
    return this.api
      .get<Schemas['InvitationDeliveryResponse']>(`tenant/members/invitations/${id}/delivery`)
      .pipe(
        map(({ data, ...response }) => ({ ...response, data: invitationDeliveryFromWire(data) })),
      );
  }

  revokeInvitation(id: string): Observable<ApiResponse<void>> {
    return this.api.delete<void>(`tenant/members/invitations/${id}`);
  }

  getSkills(): Observable<ApiResponse<Skill[]>> {
    return this.api
      .get<Schemas['SkillListResponse']>('tenant/skills')
      .pipe(map(({ data, ...response }) => ({ ...response, data: data.data.map(skillFromWire) })));
  }

  createSkill(payload: Schemas['CreateSkillPayload']): Observable<ApiResponse<Skill>> {
    return this.api
      .post<Schemas['Skill']>('tenant/skills', payload)
      .pipe(map(({ data, ...response }) => ({ ...response, data: skillFromWire(data) })));
  }

  renameSkill(id: string, payload: Schemas['RenameSkillPayload']): Observable<ApiResponse<Skill>> {
    return this.api
      .patch<Schemas['Skill']>(`tenant/skills/${id}`, payload)
      .pipe(map(({ data, ...response }) => ({ ...response, data: skillFromWire(data) })));
  }

  deleteSkill(id: string): Observable<ApiResponse<void>> {
    return this.api.delete<void>(`tenant/skills/${id}`);
  }

  setMemberSkills(
    membershipId: string,
    payload: Schemas['SetMemberSkillsPayload'],
  ): Observable<ApiResponse<Skill[]>> {
    return this.api
      .put<Schemas['MemberSkillsResponse']>(`tenant/members/${membershipId}/skills`, payload)
      .pipe(map(({ data, ...response }) => ({ ...response, data: data.data.map(skillFromWire) })));
  }

  private params(query: TeamMemberQuery | InvitationQuery): HttpParams {
    let params = new HttpParams();
    for (const [key, value] of Object.entries(query))
      if (value !== undefined) params = params.set(key, String(value));
    return params;
  }
}
