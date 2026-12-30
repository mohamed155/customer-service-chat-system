import { provideZonelessChangeDetection } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideTaiga } from '@taiga-ui/core';
import { of, Subject, throwError } from 'rxjs';
import { TeamMember } from '../../../core/api/tenant-api.models';
import { APP_CONFIG } from '../../../core/config/app-config';
import { PermissionsService } from '../../../core/authz/permissions.service';
import { RoutingCapacityApiService } from '../../../core/api/routing-capacity-api.service';
import { MfaService } from '../../../core/auth/mfa.service';
import { CurrentUserService } from '../../../core/tenant/current-user.service';
import { LocaleService } from '../../../core/i18n/locale.service';
import {
  provideTenantStore,
  tenantStore,
  testTenant,
} from '../../../core/state/testing/tenant-store.testing';
import { TeamApiService } from './team-api.service';
import { TeamListComponent } from './team-list.component';

describe('TeamListComponent', () => {
  const mockApi = {
    getMembers: vi.fn(),
    getInvitations: vi.fn(),
    createInvitation: vi.fn(),
    revokeInvitation: vi.fn(),
    patchMember: vi.fn(),
  };
  const mockRoutingCapacityApi = {
    get: vi.fn(),
    setDefault: vi.fn(),
    setAgent: vi.fn(),
  };

  const mockPermissions = { has: vi.fn().mockReturnValue(true) };

  const mockCurrentUserService = {
    currentUser: vi.fn().mockReturnValue({
      id: 'current-user',
      memberships: [{ role: 'owner' }],
    }),
  };

  // Actor is 'owner' rank 5 by default, so both admin (rank 4) and agent (rank 2)
  // members below are manageable and their row actions should render.
  const members: TeamMember[] = [
    {
      id: 'm-1',
      userId: 'u-1',
      displayName: 'Alice',
      email: 'alice@test.com',
      role: 'admin',
      status: 'active',
      joinedAt: '2026-01-15T00:00:00Z',
    },
    {
      id: 'm-2',
      userId: 'u-2',
      displayName: 'Bob',
      email: 'bob@test.com',
      role: 'agent',
      status: 'disabled',
      joinedAt: '2026-02-20T00:00:00Z',
    },
  ];

  function configureModule(extraProviders: unknown[] = []) {
    return TestBed.configureTestingModule({
      imports: [TeamListComponent],
      providers: [
        provideTaiga(),
        provideZonelessChangeDetection(),
        { provide: APP_CONFIG, useValue: { publicDashboardUrl: 'https://dashboard.example.com' } },
        { provide: TeamApiService, useValue: mockApi },
        { provide: RoutingCapacityApiService, useValue: mockRoutingCapacityApi },
        { provide: PermissionsService, useValue: mockPermissions },
        { provide: CurrentUserService, useValue: mockCurrentUserService },
        ...extraProviders,
      ],
    });
  }

  beforeEach(() => {
    mockApi.getMembers.mockReset();
    mockApi.getInvitations.mockReset();
    mockApi.createInvitation.mockReset();
    mockApi.revokeInvitation.mockReset();
    mockApi.patchMember.mockReset();
    mockRoutingCapacityApi.get.mockReset();
    mockRoutingCapacityApi.setDefault.mockReset();
    mockRoutingCapacityApi.setAgent.mockReset();
    mockRoutingCapacityApi.get.mockReturnValue(
      of({
        data: {
          default_capacity: 10,
          agents: [
            {
              membership_id: 'm-1',
              display_name: 'Alice',
              override: null,
              effective: 10,
              open_load: 2,
            },
          ],
        },
      }),
    );
    mockPermissions.has.mockReturnValue(true);
    mockCurrentUserService.currentUser.mockReturnValue({
      id: 'current-user',
      memberships: [{ role: 'owner' }],
    });
  });

  it('renders the team page header', async () => {
    mockApi.getMembers.mockReturnValue(
      of({ data: { items: [], nextCursor: null, hasMore: false } }),
    );
    mockApi.getInvitations.mockReturnValue(
      of({ data: { items: [], nextCursor: null, hasMore: false } }),
    );
    configureModule();
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(TeamListComponent);
    fixture.detectChanges();
    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('Team');
    });
  });

  it('shows empty state when no members', async () => {
    mockApi.getMembers.mockReturnValue(
      of({ data: { items: [], nextCursor: null, hasMore: false } }),
    );
    mockApi.getInvitations.mockReturnValue(
      of({ data: { items: [], nextCursor: null, hasMore: false } }),
    );
    configureModule();
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(TeamListComponent);
    fixture.detectChanges();
    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.querySelector('app-empty-state')).toBeTruthy();
    });
    expect(fixture.nativeElement.textContent).toContain('No team members');
  });

  it('keeps search and invite controls visible when the roster is empty (FR-001/FR-014)', async () => {
    mockApi.getMembers.mockReturnValue(
      of({ data: { items: [], nextCursor: null, hasMore: false } }),
    );
    mockApi.getInvitations.mockReturnValue(
      of({ data: { items: [], nextCursor: null, hasMore: false } }),
    );
    mockPermissions.has.mockReturnValue(true);
    configureModule();
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(TeamListComponent);
    fixture.detectChanges();
    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.querySelector('app-search-input')).toBeTruthy();
      expect(fixture.nativeElement.textContent).toContain('Invite');
    });
  });

  it('renders member rows in the data table', async () => {
    mockApi.getMembers.mockReturnValue(
      of({ data: { items: members, nextCursor: null, hasMore: false } }),
    );
    mockApi.getInvitations.mockReturnValue(
      of({ data: { items: [], nextCursor: null, hasMore: false } }),
    );
    configureModule();
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(TeamListComponent);
    fixture.detectChanges();
    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('Alice');
      expect(fixture.nativeElement.textContent).toContain('Bob');
    });
  });

  it('shows capacity loading, errors with request ID, and retries without blocking the roster', async () => {
    const pending = new Subject<never>();
    mockApi.getMembers.mockReturnValue(
      of({ data: { items: members, nextCursor: null, hasMore: false } }),
    );
    mockApi.getInvitations.mockReturnValue(
      of({ data: { items: [], nextCursor: null, hasMore: false } }),
    );
    mockRoutingCapacityApi.get
      .mockReturnValueOnce(pending)
      .mockReturnValueOnce(of({ data: { default_capacity: 10, agents: [] } }));
    configureModule();
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(TeamListComponent);
    fixture.detectChanges();
    await fixture.whenStable();
    fixture.detectChanges();
    const root: HTMLElement = fixture.nativeElement;
    expect(root.textContent).toContain('Loading capacity');
    expect(root.textContent).toContain('Alice');
    pending.error({
      code: 'unavailable',
      message: 'Unavailable',
      status: 503,
      requestId: 'req-test',
    });
    fixture.detectChanges();
    expect(root.textContent).toContain('reqtest');
    expect(
      root.querySelector('app-inline-alert[role="alert"], app-inline-alert [role="alert"]'),
    ).toBeTruthy();
    expect(root.textContent).toContain('Disable');
    const retry = Array.from(root.querySelectorAll('button')).find(
      (button) => button.textContent?.trim() === 'Retry',
    );
    expect(retry).toBeTruthy();
    retry!.click();
    fixture.detectChanges();
    expect(mockRoutingCapacityApi.get).toHaveBeenCalledTimes(2);
    expect(root.textContent).toContain('Capacity unavailable for this member');
  });

  it.each(['malformed', 'failed'] as const)(
    'keeps member actions working when capacity loading is %s',
    async (outcome) => {
      mockApi.getMembers
        .mockReturnValueOnce(of({ data: { items: members, nextCursor: null, hasMore: false } }))
        .mockReturnValue(
          of({
            data: {
              items: [{ ...members[0], status: 'disabled' }, members[1]],
              nextCursor: null,
              hasMore: false,
            },
          }),
        );
      mockApi.getInvitations.mockReturnValue(
        of({ data: { items: [], nextCursor: null, hasMore: false } }),
      );
      mockApi.patchMember.mockReturnValue(of({ data: { ...members[0], status: 'disabled' } }));
      mockRoutingCapacityApi.get.mockReturnValue(
        outcome === 'malformed'
          ? of({ data: { items: [], nextCursor: null, hasMore: false } })
          : throwError(() => ({ code: 'unavailable', message: 'Unavailable', status: 503 })),
      );
      configureModule();
      await TestBed.compileComponents();
      const fixture = TestBed.createComponent(TeamListComponent);
      fixture.detectChanges();
      await fixture.whenStable();
      fixture.detectChanges();
      const root: HTMLElement = fixture.nativeElement;
      const row = Array.from(root.querySelectorAll('tr')).find((item) =>
        item.textContent?.includes('Alice'),
      );
      expect(row).toBeTruthy();
      const disable = Array.from(row!.querySelectorAll('button')).find(
        (button) => button.textContent?.trim() === 'Disable',
      );
      expect(disable).toBeTruthy();
      disable!.click();
      await vi.waitFor(() => {
        fixture.detectChanges();
        expect(mockApi.patchMember).toHaveBeenCalledWith('m-1', { status: 'disabled' });
        const updated = Array.from(root.querySelectorAll('tr')).find((item) =>
          item.textContent?.includes('Alice'),
        );
        expect(updated?.textContent).toContain('Disabled');
      });
    },
  );

  it('shows effective capacity and open load, and applies or clears an override', async () => {
    mockApi.getMembers.mockReturnValue(
      of({ data: { items: members, nextCursor: null, hasMore: false } }),
    );
    mockApi.getInvitations.mockReturnValue(
      of({ data: { items: [], nextCursor: null, hasMore: false } }),
    );
    mockRoutingCapacityApi.setAgent
      .mockReturnValueOnce(
        of({
          data: {
            default_capacity: 10,
            agents: [
              {
                membership_id: 'm-1',
                display_name: 'Alice',
                override: 4,
                effective: 4,
                open_load: 2,
              },
            ],
          },
        }),
      )
      .mockReturnValueOnce(
        of({
          data: {
            default_capacity: 10,
            agents: [
              {
                membership_id: 'm-1',
                display_name: 'Alice',
                override: null,
                effective: 10,
                open_load: 2,
              },
            ],
          },
        }),
      );
    configureModule();
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(TeamListComponent);
    fixture.detectChanges();
    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('effective limit: 10');
      expect(fixture.nativeElement.textContent).toContain('open/pending load: 2');
    });

    const root: HTMLElement = fixture.nativeElement;
    const input = root.querySelector<HTMLInputElement>(
      '[aria-label="Capacity override for Alice"]',
    );
    expect(input).toBeTruthy();
    if (!input) throw new Error('agent capacity input should be present');
    input.value = '4';
    input.dispatchEvent(new Event('change'));
    fixture.detectChanges();
    expect(mockRoutingCapacityApi.setAgent).toHaveBeenCalledWith('m-1', 4);

    const inherit = Array.from(root.querySelectorAll('button')).find((button) =>
      button.textContent?.includes('Inherit'),
    );
    expect(inherit).toBeTruthy();
    inherit?.click();
    fixture.detectChanges();
    expect(mockRoutingCapacityApi.setAgent).toHaveBeenNthCalledWith(2, 'm-1', null);
  });

  it('formats a numeric override using the active formatting locale', async () => {
    mockApi.getMembers.mockReturnValue(
      of({ data: { items: members, nextCursor: null, hasMore: false } }),
    );
    mockApi.getInvitations.mockReturnValue(
      of({ data: { items: [], nextCursor: null, hasMore: false } }),
    );
    mockRoutingCapacityApi.get.mockReturnValue(
      of({
        data: {
          default_capacity: 10,
          agents: [
            {
              membership_id: 'm-1',
              display_name: 'Alice',
              override: 12,
              effective: 12,
              open_load: 2,
            },
          ],
        },
      }),
    );
    configureModule();
    await TestBed.compileComponents();
    vi.spyOn(TestBed.inject(LocaleService), 'formatLocale').mockReturnValue('ar-EG');
    const fixture = TestBed.createComponent(TeamListComponent);
    fixture.detectChanges();
    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain(
        new Intl.NumberFormat('ar-EG').format(12),
      );
    });
  });

  it('shows invite button when user can manage', async () => {
    mockApi.getMembers.mockReturnValue(
      of({ data: { items: members, nextCursor: null, hasMore: false } }),
    );
    mockApi.getInvitations.mockReturnValue(
      of({ data: { items: [], nextCursor: null, hasMore: false } }),
    );
    mockPermissions.has.mockReturnValue(true);
    configureModule();
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(TeamListComponent);
    fixture.detectChanges();
    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('Invite');
    });
  });

  it('hides invite button when user cannot manage', async () => {
    mockApi.getMembers.mockReturnValue(
      of({ data: { items: members, nextCursor: null, hasMore: false } }),
    );
    mockApi.getInvitations.mockReturnValue(
      of({ data: { items: [], nextCursor: null, hasMore: false } }),
    );
    mockPermissions.has.mockReturnValue(false);
    configureModule();
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(TeamListComponent);
    fixture.detectChanges();
    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).not.toContain('Invite');
    });
  });

  it('shows pending and expired invitations in separate sections', async () => {
    mockApi.getMembers.mockReturnValue(
      of({ data: { items: members, nextCursor: null, hasMore: false } }),
    );
    mockApi.getInvitations.mockReturnValue(
      of({
        data: {
          items: [
            {
              id: 'i-1',
              email: 'new@test.com',
              role: 'agent',
              status: 'pending',
              invitedByName: 'Admin',
              emailDeliveryStatus: 'unconfigured',
              createdAt: '2026-01-01T00:00:00Z',
              expiresAt: '2026-02-01T00:00:00Z',
            },
            {
              id: 'i-2',
              email: 'stale@test.com',
              role: 'agent',
              status: 'expired',
              invitedByName: 'Admin',
              emailDeliveryStatus: 'unconfigured',
              createdAt: '2025-01-01T00:00:00Z',
              expiresAt: '2025-02-01T00:00:00Z',
            },
          ],
          nextCursor: null,
          hasMore: false,
        },
      }),
    );
    mockPermissions.has.mockReturnValue(true);
    configureModule();
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(TeamListComponent);
    fixture.detectChanges();
    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('Pending invitations');
      expect(fixture.nativeElement.textContent).toContain('new@test.com');
      expect(fixture.nativeElement.textContent).toContain('Expired invitations');
      expect(fixture.nativeElement.textContent).toContain('stale@test.com');
    });
  });

  it('renders invitation groups as accessible shared data tables', async () => {
    mockApi.getMembers.mockReturnValue(
      of({ data: { items: members, nextCursor: null, hasMore: false } }),
    );
    mockApi.getInvitations.mockReturnValue(
      of({
        data: {
          items: [
            {
              id: 'i-1',
              email: 'new@test.com',
              role: 'agent',
              status: 'pending',
              invitedByName: 'Admin',
              emailDeliveryStatus: 'unconfigured',
              createdAt: '2026-01-01T00:00:00Z',
              expiresAt: '2026-02-01T00:00:00Z',
            },
          ],
          nextCursor: null,
          hasMore: false,
        },
      }),
    );
    configureModule();
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(TeamListComponent);
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('new@test.com');
    });

    const invitationTable = fixture.nativeElement.querySelector(
      'section[aria-labelledby="pending-invitations-title"] app-data-table table',
    );
    expect(invitationTable).toBeTruthy();
    expect(invitationTable.querySelector('caption')?.textContent).toContain('Pending invitations');
    expect(invitationTable.querySelectorAll('th[scope="col"]')).toHaveLength(6);
    expect(invitationTable.querySelector('button')?.getAttribute('aria-label')).toBe(
      'Revoke invitation for new@test.com',
    );
    expect(fixture.nativeElement.querySelectorAll('app-invitation-table')).toHaveLength(1);
  });

  it('gives the member roster a caption, scoped headers, and contextual row controls', async () => {
    mockApi.getMembers.mockReturnValue(
      of({ data: { items: members, nextCursor: null, hasMore: false } }),
    );
    mockApi.getInvitations.mockReturnValue(
      of({ data: { items: [], nextCursor: null, hasMore: false } }),
    );
    configureModule();
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(TeamListComponent);
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('Alice');
    });

    const roster = fixture.nativeElement.querySelector('app-data-table table');
    expect(roster.querySelector('caption')?.textContent).toContain('Team members');
    expect(roster.querySelectorAll('th[scope="col"]')).toHaveLength(7);
    expect(
      fixture.nativeElement
        .querySelector('app-role-select app-choice-group [role="group"]')
        ?.getAttribute('aria-label'),
    ).toBe("Change Alice's role");
    const statusButtons = Array.from(
      fixture.nativeElement.querySelectorAll('app-button button') as NodeListOf<HTMLButtonElement>,
    );
    expect(
      statusButtons.find((button) => button.textContent?.trim() === 'Disable')?.ariaLabel,
    ).toBe('Disable Alice');
    expect(statusButtons.find((button) => button.textContent?.trim() === 'Enable')?.ariaLabel).toBe(
      'Enable Bob',
    );
  });

  it('renders invitation load errors instead of no invitations', async () => {
    mockApi.getMembers.mockReturnValue(
      of({ data: { items: members, nextCursor: null, hasMore: false } }),
    );
    mockApi.getInvitations.mockReturnValue(
      throwError(() => ({
        code: 'internal_error',
        message: 'Invitation load failed',
        status: 503,
      })),
    );
    configureModule();
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(TeamListComponent);
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('Unable to load invitations');
      // The text for the code from the catalog, not the API's message.
      expect(fixture.nativeElement.textContent).toContain('temporarily unavailable');
      expect(fixture.nativeElement.textContent).not.toContain('Invitation load failed');
      expect(fixture.nativeElement.textContent).not.toContain('No invitations found');
    });
  });

  it('switches the invitation list to accepted invitations from the status filter', async () => {
    mockApi.getMembers.mockReturnValue(
      of({ data: { items: members, nextCursor: null, hasMore: false } }),
    );
    mockApi.getInvitations.mockReturnValueOnce(
      of({
        data: {
          items: [
            {
              id: 'i-1',
              email: 'new@test.com',
              role: 'agent',
              status: 'pending',
              invitedByName: 'Admin',
              emailDeliveryStatus: 'unconfigured',
              createdAt: '2026-01-01T00:00:00Z',
              expiresAt: '2026-02-01T00:00:00Z',
            },
            {
              id: 'i-2',
              email: 'joined@test.com',
              role: 'agent',
              status: 'accepted',
              invitedByName: 'Admin',
              emailDeliveryStatus: 'unconfigured',
              createdAt: '2026-01-02T00:00:00Z',
              expiresAt: '2026-02-02T00:00:00Z',
            },
          ],
          nextCursor: null,
          hasMore: false,
        },
      }),
    );
    mockApi.getInvitations.mockReturnValueOnce(
      of({
        data: {
          items: [
            {
              id: 'i-2',
              email: 'joined@test.com',
              role: 'agent',
              status: 'accepted',
              invitedByName: 'Admin',
              emailDeliveryStatus: 'unconfigured',
              createdAt: '2026-01-02T00:00:00Z',
              expiresAt: '2026-02-02T00:00:00Z',
            },
          ],
          nextCursor: null,
          hasMore: false,
        },
      }),
    );
    mockPermissions.has.mockReturnValue(true);
    configureModule();
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(TeamListComponent);
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      const filters = fixture.nativeElement.querySelectorAll('app-select-filter');
      expect(filters.length).toBeGreaterThanOrEqual(2);
    });

    const invitationFilter = fixture.nativeElement.querySelectorAll(
      'app-select-filter select',
    )[1] as HTMLSelectElement;
    invitationFilter.value = 'accepted';
    invitationFilter.dispatchEvent(new Event('change', { bubbles: true }));
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(mockApi.getInvitations).toHaveBeenCalledWith({ limit: 25, status: 'accepted' });
      expect(fixture.nativeElement.textContent).toContain('joined@test.com');
    });
  });

  it('hides the revoke button for an invitation whose role outranks the actor', async () => {
    mockApi.getMembers.mockReturnValue(
      of({ data: { items: [], nextCursor: null, hasMore: false } }),
    );
    mockApi.getInvitations.mockReturnValue(
      of({
        data: {
          items: [
            {
              id: 'i-1',
              email: 'senior@test.com',
              role: 'admin',
              status: 'pending',
              invitedByName: 'Admin',
              emailDeliveryStatus: 'unconfigured',
              createdAt: '2026-01-01T00:00:00Z',
              expiresAt: '2026-02-01T00:00:00Z',
            },
          ],
          nextCursor: null,
          hasMore: false,
        },
      }),
    );
    mockCurrentUserService.currentUser.mockReturnValue({
      id: 'current-user',
      memberships: [
        {
          tenantId: 'tenant-1',
          tenantName: 'Acme',
          tenantSlug: 'acme',
          role: 'manager',
        },
      ],
    });
    mockPermissions.has.mockImplementation((perm: string) => perm !== 'owner.assign');
    configureModule([provideTenantStore()]);
    tenantStore().activate(testTenant('tenant-1', 'Acme'));
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(TeamListComponent);
    fixture.detectChanges();
    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('senior@test.com');
    });
    expect(fixture.nativeElement.querySelector('.revoke-btn')).toBeNull();
  });

  it('uses the active tenant membership when resolving the current role', async () => {
    mockApi.getMembers.mockReturnValue(
      of({ data: { items: members, nextCursor: null, hasMore: false } }),
    );
    mockApi.getInvitations.mockReturnValue(
      of({ data: { items: [], nextCursor: null, hasMore: false } }),
    );
    mockCurrentUserService.currentUser.mockReturnValue({
      id: 'current-user',
      memberships: [
        { tenantId: 'tenant-1', tenantName: 'One', tenantSlug: 'one', role: 'viewer' },
        { tenantId: 'tenant-2', tenantName: 'Two', tenantSlug: 'two', role: 'owner' },
      ],
    });
    mockPermissions.has.mockImplementation(
      (perm: string) => perm === 'members.manage' || perm === 'owner.assign',
    );
    configureModule([provideTenantStore()]);
    tenantStore().activate(testTenant('tenant-2', 'Two'));
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(TeamListComponent);
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      const ownerOptionVisible = Array.from(
        fixture.nativeElement.querySelectorAll(
          'app-role-select app-choice-group button',
        ) as NodeListOf<HTMLButtonElement>,
      ).some((button) => button.textContent?.trim() === 'Owner');
      expect(ownerOptionVisible).toBe(true);
    });
  });

  it('shows dialog when invite button is clicked', async () => {
    mockApi.getMembers.mockReturnValue(
      of({ data: { items: members, nextCursor: null, hasMore: false } }),
    );
    mockApi.getInvitations.mockReturnValue(
      of({ data: { items: [], nextCursor: null, hasMore: false } }),
    );
    mockPermissions.has.mockReturnValue(true);
    configureModule();
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(TeamListComponent);
    fixture.detectChanges();
    await vi.waitFor(() => {
      fixture.detectChanges();
      const inviteBtn = Array.from(
        fixture.nativeElement.querySelectorAll(
          'app-button button',
        ) as NodeListOf<HTMLButtonElement>,
      ).find((button) => button.textContent?.trim() === 'Invite');
      if (inviteBtn) {
        inviteBtn.click();
        fixture.detectChanges();
      }
      expect(fixture.componentInstance['showInviteDialog']()).toBe(true);
    });
  });

  it('closes the skills dialog when the active tenant changes', async () => {
    mockApi.getMembers.mockReturnValue(
      of({ data: { items: [], nextCursor: null, hasMore: false } }),
    );
    mockApi.getInvitations.mockReturnValue(
      of({ data: { items: [], nextCursor: null, hasMore: false } }),
    );
    configureModule([
      provideTenantStore(),
      {
        provide: TeamApiService,
        useValue: { ...mockApi, getSkills: vi.fn(() => of({ data: [] })) },
      },
    ]);
    tenantStore().activate(testTenant('tenant-1', 'Acme'));
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(TeamListComponent);
    fixture.detectChanges();

    const skillsButton = Array.from(
      fixture.nativeElement.querySelectorAll('app-button button') as NodeListOf<HTMLButtonElement>,
    ).find((button) => button.textContent?.trim() === 'Skills');
    expect(skillsButton).toBeTruthy();
    skillsButton?.click();
    await fixture.whenStable();
    fixture.detectChanges();
    await vi.waitFor(() =>
      expect(fixture.nativeElement.querySelector('[role="dialog"]')).toBeTruthy(),
    );
    expect(fixture.componentInstance['showSkillsManager']()).toBe(true);

    tenantStore().switchTo(testTenant('tenant-2', 'Two'));
    fixture.detectChanges();
    expect(fixture.componentInstance['showSkillsManager']()).toBe(false);
  });

  it('shows role select and disable buttons when the actor outranks the members', async () => {
    mockApi.getMembers.mockReturnValue(
      of({ data: { items: members, nextCursor: null, hasMore: false } }),
    );
    mockApi.getInvitations.mockReturnValue(
      of({ data: { items: [], nextCursor: null, hasMore: false } }),
    );
    mockPermissions.has.mockReturnValue(true);
    configureModule();
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(TeamListComponent);
    fixture.detectChanges();
    await vi.waitFor(() => {
      fixture.detectChanges();
      const roleSelects = fixture.nativeElement.querySelectorAll('app-role-select');
      expect(roleSelects.length).toBe(2);
      const actionBtns = Array.from(
        fixture.nativeElement.querySelectorAll(
          'app-button button',
        ) as NodeListOf<HTMLButtonElement>,
      ).filter((button) => ['Disable', 'Enable'].includes(button.textContent?.trim() ?? ''));
      expect(actionBtns.length).toBe(2);
    });
  });

  it('hides role select and disable buttons when user cannot manage members', async () => {
    mockApi.getMembers.mockReturnValue(
      of({ data: { items: members, nextCursor: null, hasMore: false } }),
    );
    mockApi.getInvitations.mockReturnValue(
      of({ data: { items: [], nextCursor: null, hasMore: false } }),
    );
    mockPermissions.has.mockReturnValue(false);
    configureModule();
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(TeamListComponent);
    fixture.detectChanges();
    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.querySelector('app-role-select')).toBeNull();
      const actionBtns = Array.from(
        fixture.nativeElement.querySelectorAll(
          'app-button button',
        ) as NodeListOf<HTMLButtonElement>,
      ).filter((button) => ['Disable', 'Enable'].includes(button.textContent?.trim() ?? ''));
      expect(actionBtns.length).toBe(0);
    });
  });

  it('hides row actions for a member whose rank is at or above the actor (rank-gated, FR-016)', async () => {
    mockApi.getMembers.mockReturnValue(
      of({ data: { items: members, nextCursor: null, hasMore: false } }),
    );
    mockApi.getInvitations.mockReturnValue(
      of({ data: { items: [], nextCursor: null, hasMore: false } }),
    );
    // A manager (rank 3) may not act on Alice, an admin (rank 4), but may act on Bob, an
    // agent (rank 2).
    mockCurrentUserService.currentUser.mockReturnValue({
      id: 'current-user',
      memberships: [
        {
          tenantId: 'tenant-1',
          tenantName: 'Acme',
          tenantSlug: 'acme',
          role: 'manager',
        },
      ],
    });
    mockPermissions.has.mockReturnValue(true);
    configureModule([provideTenantStore()]);
    tenantStore().activate(testTenant('tenant-1', 'Acme'));
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(TeamListComponent);
    fixture.detectChanges();
    await vi.waitFor(() => {
      fixture.detectChanges();
      const roleSelects = fixture.nativeElement.querySelectorAll('app-role-select');
      expect(roleSelects.length).toBe(1);
      const actionBtns = Array.from(
        fixture.nativeElement.querySelectorAll(
          'app-button button',
        ) as NodeListOf<HTMLButtonElement>,
      ).filter((button) => ['Disable', 'Enable'].includes(button.textContent?.trim() ?? ''));
      expect(actionBtns.length).toBe(1);
    });
  });

  it('shows "Disable" for active members and "Enable" for disabled members', async () => {
    mockApi.getMembers.mockReturnValue(
      of({ data: { items: members, nextCursor: null, hasMore: false } }),
    );
    mockApi.getInvitations.mockReturnValue(
      of({ data: { items: [], nextCursor: null, hasMore: false } }),
    );
    mockPermissions.has.mockReturnValue(true);
    configureModule();
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(TeamListComponent);
    fixture.detectChanges();
    await vi.waitFor(() => {
      fixture.detectChanges();
      const buttons = Array.from(
        fixture.nativeElement.querySelectorAll(
          'app-button button',
        ) as NodeListOf<HTMLButtonElement>,
      ).filter((button) => ['Disable', 'Enable'].includes(button.textContent?.trim() ?? ''));
      expect(buttons.length).toBe(2);
      expect(buttons[0].textContent).toContain('Disable');
      expect(buttons[1].textContent).toContain('Enable');
    });
  });

  it('calls patchMember with disabled status when clicking Disable, and reloads on success', async () => {
    mockApi.getMembers.mockReturnValue(
      of({ data: { items: members, nextCursor: null, hasMore: false } }),
    );
    mockApi.getInvitations.mockReturnValue(
      of({ data: { items: [], nextCursor: null, hasMore: false } }),
    );
    mockApi.patchMember.mockReturnValue(of({ data: members[0] }));
    mockPermissions.has.mockReturnValue(true);
    configureModule();
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(TeamListComponent);
    fixture.detectChanges();
    await vi.waitFor(() => {
      fixture.detectChanges();
      const buttons = Array.from(
        fixture.nativeElement.querySelectorAll(
          'app-button button',
        ) as NodeListOf<HTMLButtonElement>,
      ).filter((button) => ['Disable', 'Enable'].includes(button.textContent?.trim() ?? ''));
      expect(buttons.length).toBe(2);
      buttons[0].click();
      fixture.detectChanges();
    });
    expect(mockApi.patchMember).toHaveBeenCalledWith('m-1', { status: 'disabled' });
    // getMembers is called once on init and once again after the mutation succeeds.
    await vi.waitFor(() => {
      expect(mockApi.getMembers).toHaveBeenCalledTimes(2);
    });
  });

  it('surfaces a mutation error near the row instead of only logging to console', async () => {
    mockApi.getMembers.mockReturnValue(
      of({ data: { items: members, nextCursor: null, hasMore: false } }),
    );
    mockApi.getInvitations.mockReturnValue(
      of({ data: { items: [], nextCursor: null, hasMore: false } }),
    );
    mockApi.patchMember.mockReturnValue(
      throwError(() => ({
        code: 'conflict',
        message: 'Cannot disable the last owner',
        status: 409,
      })),
    );
    mockPermissions.has.mockReturnValue(true);
    configureModule();
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(TeamListComponent);
    fixture.detectChanges();
    await vi.waitFor(() => {
      fixture.detectChanges();
      const buttons = Array.from(
        fixture.nativeElement.querySelectorAll(
          'app-button button',
        ) as NodeListOf<HTMLButtonElement>,
      ).filter((button) => ['Disable', 'Enable'].includes(button.textContent?.trim() ?? ''));
      buttons[0].click();
      fixture.detectChanges();
    });
    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('The request could not be completed');
      expect(fixture.nativeElement.textContent).not.toContain('Cannot disable the last owner');
      expect(fixture.nativeElement.querySelector('app-inline-alert [role="alert"]')).toBeTruthy();
    });
  });

  it('calls patchMember with the new role when a row role-select changes', async () => {
    mockApi.getMembers.mockReturnValue(
      of({ data: { items: members, nextCursor: null, hasMore: false } }),
    );
    mockApi.getInvitations.mockReturnValue(
      of({ data: { items: [], nextCursor: null, hasMore: false } }),
    );
    mockApi.patchMember.mockReturnValue(of({ data: members[0] }));
    mockPermissions.has.mockReturnValue(true);
    configureModule();
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(TeamListComponent);
    fixture.detectChanges();
    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.querySelectorAll('app-role-select').length).toBe(2);
    });

    // Drive the change through the component method directly (role-select internals are
    // covered by role-select.component.spec.ts and must not be re-tested here).
    fixture.componentInstance['changeRole'](members[0], 'manager');
    expect(mockApi.patchMember).toHaveBeenCalledWith('m-1', { role: 'manager' });
  });

  describe("resetting a member's two-step verification", () => {
    const mfa = { resetMember: vi.fn(), resetUser: vi.fn() };

    async function renderMembers() {
      mockApi.getMembers.mockReturnValue(
        of({ data: { items: members, nextCursor: null, hasMore: false } }),
      );
      mockApi.getInvitations.mockReturnValue(
        of({ data: { items: [], nextCursor: null, hasMore: false } }),
      );
      configureModule([{ provide: MfaService, useValue: mfa }]);
      await TestBed.compileComponents();
      const fixture = TestBed.createComponent(TeamListComponent);
      fixture.detectChanges();
      await vi.waitFor(() => {
        fixture.detectChanges();
        expect(fixture.nativeElement.textContent).toContain('Alice');
      });
      return fixture;
    }

    const resetButton = (el: HTMLElement, name: string): HTMLButtonElement | undefined =>
      Array.from(el.querySelectorAll<HTMLButtonElement>('button')).find(
        (b) => b.getAttribute('aria-label') === `Reset two-step verification for ${name}`,
      );
    const dialogButton = (el: HTMLElement, text: string): HTMLButtonElement =>
      Array.from(el.querySelectorAll<HTMLButtonElement>('app-dialog-shell button')).find((b) =>
        b.textContent?.includes(text),
      )!;

    beforeEach(() => {
      mfa.resetMember.mockReset().mockResolvedValue(undefined);
      mfa.resetUser.mockReset().mockResolvedValue(undefined);
    });

    it('offers a reset for each other member to an owner, behind a confirmation', async () => {
      const fixture = await renderMembers();
      const el: HTMLElement = fixture.nativeElement;
      expect(resetButton(el, 'Alice')).toBeTruthy();
      expect(resetButton(el, 'Bob')).toBeTruthy();

      resetButton(el, 'Alice')!.click();
      fixture.detectChanges();
      expect(el.querySelector('app-dialog-shell')!.textContent).toContain(
        "removes Alice's authenticator",
      );
      expect(mfa.resetMember).not.toHaveBeenCalled();
    });

    it('resets by membership id when an owner confirms, and says what happened', async () => {
      const fixture = await renderMembers();
      const el: HTMLElement = fixture.nativeElement;
      resetButton(el, 'Bob')!.click();
      fixture.detectChanges();
      dialogButton(el, 'Reset').click();
      await fixture.whenStable();
      fixture.detectChanges();

      expect(mfa.resetMember).toHaveBeenCalledWith('m-2');
      expect(mfa.resetUser).not.toHaveBeenCalled();
      expect(el.textContent).toContain('Bob was signed out everywhere');
      expect(el.querySelector('app-dialog-shell')).toBeNull();
    });

    it('does nothing when the confirmation is cancelled', async () => {
      const fixture = await renderMembers();
      const el: HTMLElement = fixture.nativeElement;
      resetButton(el, 'Bob')!.click();
      fixture.detectChanges();
      dialogButton(el, 'Cancel').click();
      fixture.detectChanges();
      expect(mfa.resetMember).not.toHaveBeenCalled();
      expect(el.querySelector('app-dialog-shell')).toBeNull();
    });

    it('uses the platform reset, by user id, for a platform administrator who is not an owner', async () => {
      mockPermissions.has.mockImplementation((permission: string) => permission !== 'owner.assign');
      const fixture = await renderMembers();
      const el: HTMLElement = fixture.nativeElement;
      resetButton(el, 'Bob')!.click();
      fixture.detectChanges();
      dialogButton(el, 'Reset').click();
      await fixture.whenStable();

      expect(mfa.resetUser).toHaveBeenCalledWith('u-2');
      expect(mfa.resetMember).not.toHaveBeenCalled();
    });

    it('offers no reset to someone who is neither an owner nor a platform administrator', async () => {
      mockPermissions.has.mockImplementation(
        (permission: string) => permission !== 'owner.assign' && permission !== 'platform.admin',
      );
      const fixture = await renderMembers();
      expect(resetButton(fixture.nativeElement, 'Bob')).toBeUndefined();
    });

    it('explains a refusal for a member who belongs to other workspaces', async () => {
      mfa.resetMember.mockRejectedValue({ code: 'unauthorized', message: 'x', status: 403 });
      const fixture = await renderMembers();
      const el: HTMLElement = fixture.nativeElement;
      resetButton(el, 'Bob')!.click();
      fixture.detectChanges();
      dialogButton(el, 'Reset').click();
      await fixture.whenStable();
      fixture.detectChanges();
      expect(el.textContent).toContain('Ask a platform administrator');
    });

    it.each([
      [{ code: 'mfa_step_up_required', message: 'raw', status: 401 }, 'The reset was cancelled.'],
      [
        {
          code: 'internal_error',
          message: 'raw',
          status: 500,
          requestId: 'req_0197f2b4-53a1-7cc3-9d2e-1a2b3c4d5e6f',
        },
        'The reset did not go through.',
      ],
    ])('words a failed reset by its code (%j)', async (failure, text) => {
      mfa.resetMember.mockRejectedValue(failure);
      const fixture = await renderMembers();
      const el: HTMLElement = fixture.nativeElement;
      resetButton(el, 'Bob')!.click();
      fixture.detectChanges();
      dialogButton(el, 'Reset').click();
      await fixture.whenStable();
      fixture.detectChanges();
      expect(el.textContent).toContain(text);
      expect(el.textContent).not.toContain('raw');
      expect(el.querySelector('[data-testid="reference"]')?.textContent ?? null).toBe(
        failure.status === 500 ? '3c4d5e6f' : null,
      );
    });

    it("does not offer a reset on the signed-in user's own row", async () => {
      mockCurrentUserService.currentUser.mockReturnValue({
        id: 'u-1',
        memberships: [{ role: 'owner' }],
      });
      const fixture = await renderMembers();
      expect(resetButton(fixture.nativeElement, 'Alice')).toBeUndefined();
      expect(resetButton(fixture.nativeElement, 'Bob')).toBeTruthy();
    });
  });
});
