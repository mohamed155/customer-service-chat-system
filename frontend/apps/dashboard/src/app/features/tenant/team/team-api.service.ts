import { inject, Injectable } from '@angular/core';
import { Observable, map } from 'rxjs';
import { ApiService } from '../../../core/api/api.service';
import { ApiListQuery, ApiResponse, PaginatedResponse } from '../../../core/api/api.models';
import type { components } from '../../../core/api/generated/api';
import {
  TeamMember,
  TeamMemberQuery,
  InvitationQuery,
  TenantInvitation,
  CreateInvitationPayload,
  CreateInvitationResponse,
  PatchMemberPayload,
  InvitationDeliveryResponse,
  Skill,
} from '../../../core/api/tenant-api.models';

type Schemas = components['schemas'];

@Injectable({ providedIn: 'root' })
export class TeamApiService {
  private readonly api = inject(ApiService);

  getMembers(query: TeamMemberQuery = {}): Observable<ApiResponse<PaginatedResponse<TeamMember>>> {
    return this.api.list<TeamMember>('tenant/members', query as ApiListQuery);
  }

  patchMember(id: string, payload: PatchMemberPayload): Observable<ApiResponse<TeamMember>> {
    return this.api.patch<TeamMember>(`tenant/members/${id}`, payload);
  }

  getInvitations(
    query: InvitationQuery = {},
  ): Observable<ApiResponse<PaginatedResponse<TenantInvitation>>> {
    return this.api.list<TenantInvitation>('tenant/members/invitations', query);
  }

  createInvitation(
    payload: CreateInvitationPayload,
  ): Observable<ApiResponse<CreateInvitationResponse>> {
    return this.api.post<CreateInvitationResponse>('tenant/members/invitations', payload);
  }

  getInvitationDelivery(id: string): Observable<ApiResponse<InvitationDeliveryResponse>> {
    return this.api.get<InvitationDeliveryResponse>(`tenant/members/invitations/${id}/delivery`);
  }

  revokeInvitation(id: string): Observable<ApiResponse<void>> {
    return this.api.delete<void>(`tenant/members/invitations/${id}`);
  }

  getSkills(): Observable<ApiResponse<Skill[]>> {
    return this.api
      .get<Schemas['SkillListResponse']>('tenant/skills')
      .pipe(map(({ data, ...response }) => ({ ...response, data: data.data })));
  }

  createSkill(name: string): Observable<ApiResponse<Skill>> {
    return this.api.post<Schemas['Skill']>('tenant/skills', {
      name,
    } satisfies Schemas['CreateSkillPayload']);
  }

  renameSkill(id: string, name: string): Observable<ApiResponse<Skill>> {
    return this.api.patch<Schemas['Skill']>(`tenant/skills/${id}`, {
      name,
    } satisfies Schemas['RenameSkillPayload']);
  }

  deleteSkill(id: string): Observable<ApiResponse<void>> {
    return this.api.delete<void>(`tenant/skills/${id}`);
  }

  setMemberSkills(membershipId: string, skillIds: string[]): Observable<ApiResponse<Skill[]>> {
    return this.api
      .put<Schemas['MemberSkillsResponse']>(`tenant/members/${membershipId}/skills`, {
        skillIds,
      } satisfies Schemas['SetMemberSkillsPayload'])
      .pipe(map(({ data, ...response }) => ({ ...response, data: data.data })));
  }
}
