import { TestBed } from '@angular/core/testing';
import { firstValueFrom, of, throwError } from 'rxjs';
import type { components } from '../../../core/api/generated/api';
import { ApiService } from '../../../core/api/api.service';
import { TeamApiService } from './team-api.service';

type Schemas = components['schemas'];

describe('TeamApiService', () => {
  let service: TeamApiService;
  let api: {
    get: ReturnType<typeof vi.fn>;
    post: ReturnType<typeof vi.fn>;
    patch: ReturnType<typeof vi.fn>;
    delete: ReturnType<typeof vi.fn>;
    put: ReturnType<typeof vi.fn>;
  };

  beforeEach(() => {
    api = { get: vi.fn(), post: vi.fn(), patch: vi.fn(), delete: vi.fn(), put: vi.fn() };
    TestBed.configureTestingModule({
      providers: [TeamApiService, { provide: ApiService, useValue: api }],
    });
    service = TestBed.inject(TeamApiService);
  });

  it('maps generated team member pages and normalizes an omitted cursor', async () => {
    const member: Schemas['TeamMemberWithSkills'] = {
      id: 'm-1',
      userId: 'u-1',
      displayName: 'Alice',
      email: 'alice@test.com',
      role: 'agent',
      status: 'active',
      joinedAt: '2026-01-01T00:00:00Z',
      skills: [{ id: 's-1', name: 'billing', agentCount: 1 }],
      availability: 'available',
    };
    api.get.mockReturnValue(of({ data: { items: [member], hasMore: true } }));

    const result = await firstValueFrom(service.getMembers({ status: 'active', limit: 25 }));

    expect(api.get).toHaveBeenCalledWith(
      'tenant/members',
      expect.objectContaining({ toString: expect.any(Function) }),
    );
    expect(result.data).toEqual({
      items: [{ ...member, role: 'agent', status: 'active' }],
      nextCursor: null,
      hasMore: true,
    });
  });

  it('maps the member patch response, which has no skills or availability', async () => {
    const member: Schemas['TeamMemberResponse'] = {
      id: 'm-1',
      userId: 'u-1',
      displayName: 'Alice',
      email: 'alice@test.com',
      role: 'admin',
      status: 'active',
      joinedAt: '2026-01-01T00:00:00Z',
    };
    api.patch.mockReturnValue(of({ data: member }));

    const result = await firstValueFrom(service.patchMember('m-1', { role: 'admin' }));

    expect(api.patch).toHaveBeenCalledWith('tenant/members/m-1', { role: 'admin' });
    expect(result.data).toEqual(member);
  });

  it('maps invitation pages', async () => {
    const invitation: Schemas['InvitationListItem'] = {
      id: 'i-1',
      email: 'user@test.com',
      role: 'agent',
      status: 'pending',
      invitedByName: 'Admin',
      createdAt: '2026-01-01T00:00:00Z',
      expiresAt: '2026-02-01T00:00:00Z',
      emailDeliveryStatus: 'unconfigured',
    };
    api.get.mockReturnValue(
      of({ data: { items: [invitation], nextCursor: null, hasMore: false } }),
    );

    const result = await firstValueFrom(service.getInvitations());

    expect(api.get).toHaveBeenCalledWith('tenant/members/invitations', expect.anything());
    expect(result.data.items[0]).toEqual(invitation);
  });

  it('maps create invitation wire response', async () => {
    const invitation: Schemas['InvitationResponse'] = {
      id: 'i-1',
      email: 'user@test.com',
      role: 'agent',
      status: 'pending',
      invitedByName: 'Admin',
      createdAt: '2026-01-01T00:00:00Z',
      expiresAt: '2026-02-01T00:00:00Z',
      emailDeliveryStatus: 'queued',
    };
    const response: Schemas['CreateInvitationResponse'] = {
      invitation,
      acceptUrl: 'https://example.com/invite/token',
      emailSent: true,
      emailDeliveryStatus: 'sent',
    };
    api.post.mockReturnValue(of({ data: response }));

    const result = await firstValueFrom(
      service.createInvitation({ email: invitation.email, role: 'agent' }),
    );

    expect(api.post).toHaveBeenCalledWith('tenant/members/invitations', {
      email: invitation.email,
      role: 'agent',
    });
    expect(result.data.invitation).toEqual(invitation);
    expect(result.data.emailDeliveryStatus).toBe('sent');
  });

  it('maps delivery status from its generated response', async () => {
    const response: Schemas['InvitationDeliveryResponse'] = { emailDeliveryStatus: 'queued' };
    api.get.mockReturnValue(of({ data: response }));

    expect(
      (await firstValueFrom(service.getInvitationDelivery('i-1'))).data.emailDeliveryStatus,
    ).toBe('queued');
  });

  it('unwraps GET /tenant/skills SkillListResponse', async () => {
    const skills: Schemas['Skill'][] = [
      { id: 's-1', name: 'billing', agentCount: 3 },
      { id: 's-2', name: 'support', agentCount: 5 },
    ];
    const response: Schemas['SkillListResponse'] = { data: skills };
    api.get.mockReturnValue(of({ data: response }));

    expect((await firstValueFrom(service.getSkills())).data).toEqual(skills);
  });

  it('maps a bare created skill', async () => {
    const skill: Schemas['Skill'] = { id: 's-3', name: 'billing', agentCount: 0 };
    api.post.mockReturnValue(of({ data: skill }));
    const result = await firstValueFrom(service.createSkill({ name: 'billing' }));
    expect(api.post).toHaveBeenCalledWith('tenant/skills', { name: 'billing' });
    expect(result.data).toEqual(skill);
  });

  it('maps a bare renamed skill', async () => {
    const skill: Schemas['Skill'] = { id: 's-1', name: 'billing-v2', agentCount: 3 };
    api.patch.mockReturnValue(of({ data: skill }));
    const result = await firstValueFrom(service.renameSkill('s-1', { name: 'billing-v2' }));
    expect(api.patch).toHaveBeenCalledWith('tenant/skills/s-1', { name: 'billing-v2' });
    expect(result.data).toEqual(skill);
  });

  it('unwraps the member skills response envelope', async () => {
    const response: Schemas['MemberSkillsResponse'] = {
      data: [{ id: 's-1', name: 'billing', agentCount: 2 }],
    };
    api.put.mockReturnValue(of({ data: response }));
    const result = await firstValueFrom(service.setMemberSkills('m-1', { skillIds: ['s-1'] }));
    expect(api.put).toHaveBeenCalledWith('tenant/members/m-1/skills', { skillIds: ['s-1'] });
    expect(result.data).toEqual(response.data);
  });

  it('propagates errors from the underlying ApiService', async () => {
    const error = { code: 'forbidden', message: 'Access denied', status: 403 };
    api.get.mockReturnValue(throwError(() => error));
    await expect(firstValueFrom(service.getSkills())).rejects.toEqual(error);
  });
});
