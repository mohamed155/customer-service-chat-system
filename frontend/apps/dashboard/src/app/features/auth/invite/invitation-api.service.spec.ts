import { TestBed } from '@angular/core/testing';
import { firstValueFrom, of } from 'rxjs';
import type { components } from '../../../core/api/generated/api';
import { ApiService } from '../../../core/api/api.service';
import { InvitationApiService } from './invitation-api.service';

type Schemas = components['schemas'];

describe('InvitationApiService', () => {
  const api = { get: vi.fn(), post: vi.fn() };
  let service: InvitationApiService;

  beforeEach(() => {
    api.get.mockReset();
    api.post.mockReset();
    TestBed.configureTestingModule({
      providers: [InvitationApiService, { provide: ApiService, useValue: api }],
    });
    service = TestBed.inject(InvitationApiService);
  });

  it('maps the generated invitation preview response', async () => {
    const preview: Schemas['PreviewInvitationResponse'] = {
      tenantName: 'Acme Corp',
      email: 'user@acme.com',
      role: 'agent',
      expiresAt: '2026-02-01T00:00:00Z',
      accountExists: false,
    };
    api.get.mockReturnValue(of({ data: preview }));

    const result = await firstValueFrom(service.previewInvitation('token-123'));

    expect(api.get).toHaveBeenCalledWith('invitations/token-123');
    expect(result.data).toEqual(preview);
  });

  it('accepts with generated payload and maps the GET /me response shape', async () => {
    const payload: Schemas['AcceptInvitationPayload'] = {
      displayName: 'Alice',
      password: 'secret123',
    };
    const me: Schemas['MeResponse'] = {
      id: 'u-1',
      email: 'alice@acme.com',
      displayName: 'Alice',
      memberships: [
        {
          tenantId: 't-1',
          tenantName: 'Acme Corp',
          tenantSlug: 'acme',
          role: 'agent',
          permissions: ['members.view'],
        },
      ],
      platformPermissions: [],
    };
    api.post.mockReturnValue(of({ data: me }));

    const result = await firstValueFrom(service.acceptInvitation('token-123', payload));

    expect(api.post).toHaveBeenCalledWith('invitations/token-123/accept', payload);
    expect(result.data).toMatchObject(me);
  });
});
