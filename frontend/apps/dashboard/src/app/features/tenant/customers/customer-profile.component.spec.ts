import { provideZonelessChangeDetection, signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { ActivatedRoute, convertToParamMap, ParamMap, provideRouter } from '@angular/router';
import { provideTaiga } from '@taiga-ui/core';
import { Observable, of, Subject, throwError } from 'rxjs';
import { APP_CONFIG } from '../../../core/config/app-config';
import { PermissionsService } from '../../../core/authz/permissions.service';
import { CurrentUserService } from '../../../core/tenant/current-user.service';
import { TenantContextService } from '../../../core/tenant/tenant-context.service';
import { ApiError } from '../../../core/api/api.models';
import { ConversationSummary, CustomerDetail } from '../../../core/api/tenant-api.models';
import { CustomerProfileComponent } from './customer-profile.component';
import { CustomerProfileStore } from './customer-profile.store';
import { CustomersApiService } from '../../../core/api/customers-api.service';
import { RetentionApiService } from '../../../core/api/retention-api.service';
import {
  provideTenantStore,
  tenantStore,
  testTenant,
} from '../../../core/state/testing/tenant-store.testing';

const buildCustomer = (overrides: Partial<CustomerDetail> = {}): CustomerDetail => ({
  id: 'customer-1',
  version: 1,
  displayName: 'Sara Ali',
  email: 'sara@example.com',
  phone: '+201001234567',
  channels: ['email', 'phone'],
  identifiers: [
    { id: 'id-1', channel: 'email', identifier: 'sara@example.com' },
    { id: 'id-2', channel: 'whatsapp', identifier: '+201001234567' },
  ],
  metadata: { plan: 'enterprise', region: 'EMEA' },
  legalHold: false,
  legalHoldSince: null,
  createdAt: '2026-07-13T10:00:00Z',
  updatedAt: '2026-07-13T11:00:00Z',
  ...overrides,
});

const buildConversation = (overrides: Partial<ConversationSummary> = {}): ConversationSummary => ({
  id: 'conv-1',
  version: 1,
  channel: 'web_chat',
  status: 'open',
  lastActivityAt: '2026-07-13T11:30:00Z',
  createdAt: '2026-07-13T11:25:00Z',
  ...overrides,
});

describe('CustomerProfileComponent', () => {
  const customer = signal<CustomerDetail | null>(null);
  const conversations = signal<readonly ConversationSummary[]>([]);
  const hasMoreConversations = signal(false);
  const loading = signal(false);
  const error = signal<ApiError | null>(null);
  const notFound = signal(false);
  const customerId = signal<string | null>(null);
  const loadProfile = vi.fn();
  const reloadProfile = vi.fn();
  const retry = vi.fn();
  const reset = vi.fn();
  const replaceCustomer = vi.fn((value: CustomerDetail) => customer.set(value));

  const store = {
    customer,
    conversations,
    hasMoreConversations,
    loading,
    error,
    notFound,
    customerId,
    loadProfile,
    reloadProfile,
    retry,
    reset,
    replaceCustomer,
  };

  const mockPermissions = { has: vi.fn().mockReturnValue(true) };
  const mockApi = { updateCustomer: vi.fn() };
  const mockRetentionApi = { setHold: vi.fn() };

  function setup(options: { id?: string; paramMap?: Observable<ParamMap> } = {}) {
    loadProfile.mockReset();
    reloadProfile.mockReset();
    retry.mockReset();
    reset.mockReset();
    replaceCustomer.mockReset();
    replaceCustomer.mockImplementation((value) => customer.set(value));
    loadProfile.mockImplementation((id: string) => customerId.set(id));
    reloadProfile.mockImplementation((id: string) => customerId.set(id));
    customer.set(null);
    conversations.set([]);
    hasMoreConversations.set(false);
    loading.set(false);
    error.set(null);
    notFound.set(false);
    customerId.set(null);
    mockPermissions.has.mockReset();
    mockPermissions.has.mockReturnValue(true);
    mockApi.updateCustomer.mockReset();
    mockRetentionApi.setHold.mockReset();

    const paramMap$ = options.paramMap ?? of(convertToParamMap({ id: options.id ?? 'customer-1' }));

    TestBed.configureTestingModule({
      imports: [CustomerProfileComponent],
      providers: [
        provideTaiga(),
        provideZonelessChangeDetection(),
        provideRouter([]),
        {
          provide: APP_CONFIG,
          useValue: {
            apiBaseUrl: 'http://localhost:8080/api/v1',
            publicDashboardUrl: 'https://dashboard.example.com',
          },
        },
        { provide: PermissionsService, useValue: mockPermissions },
        { provide: CustomersApiService, useValue: mockApi },
        { provide: RetentionApiService, useValue: mockRetentionApi },
        provideTenantStore(),
        {
          provide: TenantContextService,
          useValue: { activeTenant: vi.fn().mockReturnValue(null) },
        },
        {
          provide: CurrentUserService,
          useValue: {
            currentUser: vi.fn().mockReturnValue({ id: 'current-user', memberships: [] }),
          },
        },
        { provide: CustomerProfileStore, useValue: store },
        {
          provide: ActivatedRoute,
          useValue: {
            paramMap: paramMap$,
            snapshot: { paramMap: convertToParamMap({ id: options.id ?? 'customer-1' }) },
          },
        },
      ],
    });
  }

  it('dispatches store.loadProfile with the route id on init', async () => {
    await setup();
    await TestBed.compileComponents();
    TestBed.createComponent(CustomerProfileComponent);
    expect(loadProfile).toHaveBeenCalledWith('customer-1');
  });

  it('ignores a legal-hold response after the customer route changes', async () => {
    const params = new Subject<ParamMap>();
    await setup({ id: 'customer-1', paramMap: params });
    customer.set(buildCustomer());
    const holdResponse = new Subject<{
      data: { held: boolean; subjectId: string; changedAt: string };
    }>();
    mockRetentionApi.setHold.mockReturnValue(holdResponse);
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(CustomerProfileComponent);
    fixture.detectChanges();
    params.next(convertToParamMap({ id: 'customer-1' }));
    await fixture.whenStable();
    fixture.detectChanges();

    const instance = fixture.componentInstance as unknown as {
      changeHold(event: { held: boolean; reason: string }): void;
      holdCurrent(): { held: boolean; since: string | null } | null;
    };
    instance.changeHold({ held: true, reason: 'case review' });
    params.next(convertToParamMap({ id: 'customer-2' }));
    fixture.detectChanges();
    holdResponse.next({
      data: { held: true, subjectId: 'customer-1', changedAt: '2026-01-01T00:00:00Z' },
    });

    expect(instance.holdCurrent()).toBeNull();
    expect(mockRetentionApi.setHold).toHaveBeenCalledWith(
      'customers',
      'customer-1',
      true,
      'case review',
    );
  });

  it('clears customer legal-hold state and rejects a late response on tenant switch', async () => {
    await setup();
    customer.set(buildCustomer());
    const response = new Subject<{
      data: { held: boolean; subjectId: string; changedAt: string };
    }>();
    mockRetentionApi.setHold.mockReturnValue(response);
    await TestBed.compileComponents();
    const tenants = tenantStore();
    tenants.activate(testTenant('tenant-a'));
    const fixture = TestBed.createComponent(CustomerProfileComponent);
    fixture.detectChanges();
    const instance = fixture.componentInstance as unknown as {
      changeHold(event: { held: boolean; reason: string }): void;
      holdCurrent(): { held: boolean; since: string | null } | null;
      holdBusy(): boolean | null;
      holdReason(): string;
      holdStatusKey(): string | null;
      holdErrorKey(): string | null;
    };
    const reason = (fixture.nativeElement as HTMLElement).querySelector<HTMLInputElement>(
      '#legal-hold-reason',
    );
    if (!reason) throw new Error('Legal-hold reason field should render');
    reason.value = 'old tenant reason';
    reason.dispatchEvent(new Event('input'));
    expect(instance.holdReason()).toBe('old tenant reason');
    instance.changeHold({ held: true, reason: 'case review' });

    tenants.switchTo(testTenant('tenant-b'));
    expect(instance.holdReason()).toBe('');
    fixture.detectChanges();
    await fixture.whenStable();
    response.next({
      data: { held: true, subjectId: 'customer-1', changedAt: '2026-01-01T00:00:00Z' },
    });

    expect(instance.holdCurrent()).toBeNull();
    expect(instance.holdBusy()).toBeNull();
    expect(instance.holdStatusKey()).toBeNull();
    expect(instance.holdErrorKey()).toBeNull();
    expect(instance.holdReason()).toBe('');
  });

  it('drops the local legal-hold override when fresher customer data arrives', async () => {
    await setup();
    customer.set(buildCustomer());
    mockRetentionApi.setHold.mockReturnValue(
      of({ data: { held: true, subjectId: 'customer-1', changedAt: '2026-07-14T00:00:00Z' } }),
    );
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(CustomerProfileComponent);
    fixture.detectChanges();
    const instance = fixture.componentInstance as unknown as {
      changeHold(event: { held: boolean; reason: string }): void;
      holdCurrent(): { held: boolean; since: string | null } | null;
    };
    instance.changeHold({ held: true, reason: 'case review' });
    expect(instance.holdCurrent()?.held).toBe(true);

    customer.set(buildCustomer({ legalHold: false, legalHoldSince: null, version: 2 }));
    fixture.detectChanges();

    expect(instance.holdCurrent()).toBeNull();
  });

  it('keeps an in-flight legal-hold write current when fresh customer data replaces the record', async () => {
    await setup();
    customer.set(buildCustomer());
    const pendingWrite = new Subject<{
      data: { held: boolean; subjectId: string; changedAt: string };
    }>();
    mockRetentionApi.setHold
      .mockReturnValueOnce(
        of({
          data: { held: true, subjectId: 'customer-1', changedAt: '2026-07-14T00:00:00Z' },
        }),
      )
      .mockReturnValueOnce(pendingWrite);
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(CustomerProfileComponent);
    fixture.detectChanges();
    const instance = fixture.componentInstance as unknown as {
      changeHold(event: { held: boolean; reason: string }): void;
      holdCurrent(): { held: boolean; since: string | null } | null;
      holdBusy(): boolean | null;
      holdStatusKey(): string | null;
    };

    instance.changeHold({ held: true, reason: 'case review' });
    expect(instance.holdCurrent()?.held).toBe(true);
    instance.changeHold({ held: false, reason: 'case resolved' });
    customer.set(buildCustomer({ legalHold: true, legalHoldSince: null, version: 2 }));
    fixture.detectChanges();

    expect(instance.holdCurrent()).toBeNull();
    expect(instance.holdBusy()).toBe(false);
    pendingWrite.next({
      data: { held: false, subjectId: 'customer-1', changedAt: '2026-07-15T00:00:00Z' },
    });
    expect(instance.holdCurrent()).toEqual({ held: false, since: null });
    expect(instance.holdBusy()).toBeNull();
    expect(instance.holdStatusKey()).toBe('settings.retention.holds.disabled');
    expect(reloadProfile).toHaveBeenLastCalledWith('customer-1');

    customer.set(buildCustomer({ legalHold: false, legalHoldSince: null, version: 3 }));
    fixture.detectChanges();
    expect(instance.holdCurrent()).toBeNull();
  });

  it('refuses a hold write when the store has switched to another customer', async () => {
    await setup();
    customer.set(buildCustomer());
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(CustomerProfileComponent);
    fixture.detectChanges();
    customerId.set('customer-2');
    const instance = fixture.componentInstance as unknown as {
      changeHold(event: { held: boolean; reason: string }): void;
    };

    instance.changeHold({ held: true, reason: 'case review' });

    expect(mockRetentionApi.setHold).not.toHaveBeenCalled();
  });

  it('cancels a late legal-hold callback when the component is destroyed', async () => {
    await setup();
    customer.set(buildCustomer());
    const holdResponse = new Subject<{
      data: { held: boolean; subjectId: string; changedAt: string };
    }>();
    mockRetentionApi.setHold.mockReturnValue(holdResponse);
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(CustomerProfileComponent);
    fixture.detectChanges();
    const instance = fixture.componentInstance as unknown as {
      changeHold(event: { held: boolean; reason: string }): void;
    };
    instance.changeHold({ held: true, reason: 'case review' });
    const loadsBeforeDestroy = loadProfile.mock.calls.length;
    fixture.destroy();

    holdResponse.next({
      data: { held: true, subjectId: 'customer-1', changedAt: '2026-01-01T00:00:00Z' },
    });

    expect(loadProfile).toHaveBeenCalledTimes(loadsBeforeDestroy);
  });

  it('renders the loading state while loading and no customer is loaded', async () => {
    await setup();
    loading.set(true);
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(CustomerProfileComponent);
    fixture.detectChanges();

    expect(fixture.nativeElement.querySelector('app-loading-state')).toBeTruthy();
    expect(fixture.nativeElement.querySelector('app-dashboard-card')).toBeNull();
  });

  it('renders contact info, identifiers, metadata, and history when the profile loads', async () => {
    await setup();
    customer.set(buildCustomer());
    conversations.set([
      buildConversation({ id: 'conv-2', status: 'pending', channel: 'whatsapp' }),
      buildConversation({ id: 'conv-1', status: 'open', channel: 'web_chat' }),
    ]);
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(CustomerProfileComponent);
    fixture.detectChanges();

    const text = fixture.nativeElement.textContent as string;
    expect(text).toContain('Sara Ali');
    expect(text).toContain('sara@example.com');
    expect(text).toContain('+201001234567');
    expect(text).toContain('plan');
    expect(text).toContain('enterprise');
    expect(text).toContain('region');
    expect(text).toContain('EMEA');
    expect(text).toContain('Created');
    expect(text).toContain('Updated');

    expect(
      fixture.nativeElement.querySelectorAll('app-channel-badge').length,
    ).toBeGreaterThanOrEqual(2);
    expect(fixture.nativeElement.querySelectorAll('app-status-badge')).toHaveLength(2);
  });

  it('hides the email/phone rows when the customer has no contact details', async () => {
    await setup();
    customer.set(
      buildCustomer({
        email: null,
        phone: null,
        identifiers: [{ id: 'id-9', channel: 'telegram', identifier: '@sara_t' }],
      }),
    );
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(CustomerProfileComponent);
    fixture.detectChanges();

    const cards = Array.from(
      fixture.nativeElement.querySelectorAll('app-dashboard-card') as NodeListOf<HTMLElement>,
    );
    const contactCard = cards.find((card) => card.textContent?.includes('Contact'));
    expect(contactCard).toBeDefined();
    expect(contactCard?.textContent).not.toContain('Email');
    expect(contactCard?.textContent).not.toContain('Phone');
    expect(fixture.nativeElement.textContent).toContain('@sara_t');
  });

  it('renders the empty state when the conversation history is empty', async () => {
    await setup();
    customer.set(buildCustomer());
    conversations.set([]);
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(CustomerProfileComponent);
    fixture.detectChanges();

    expect(fixture.nativeElement.textContent).toContain('No conversations yet');
  });

  it('renders an error state with a retry action that re-invokes the store', async () => {
    await setup();
    error.set({
      code: 'service_unavailable',
      message: 'Service unavailable',
      status: 503,
      requestId: 'req_0197f2b4-53a1-7cc3-9d2e-1a2b3c4d5e6f',
    });
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(CustomerProfileComponent);
    fixture.detectChanges();

    expect(fixture.nativeElement.textContent).toContain('temporarily unavailable');
    expect(fixture.nativeElement.querySelector('[data-testid="reference"]')?.textContent).toBe(
      '3c4d5e6f',
    );
    expect(fixture.nativeElement.textContent).not.toContain('Service unavailable');
    const retryButton = Array.from(
      fixture.nativeElement.querySelectorAll('button') as NodeListOf<HTMLButtonElement>,
    ).find((button) => button.textContent?.trim() === 'Try again');
    expect(retryButton).toBeTruthy();
    retryButton?.click();
    expect(retry).toHaveBeenCalledOnce();
  });

  it('exposes a back link to the customers list using APP_PATHS', async () => {
    await setup();
    customer.set(buildCustomer());
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(CustomerProfileComponent);
    fixture.detectChanges();

    const backLink = fixture.nativeElement.querySelector('a.back-link') as HTMLAnchorElement | null;
    expect(backLink).not.toBeNull();
    expect(backLink?.getAttribute('href')).toBe('/tenant/customers');
  });

  it('shows "No channel identifiers" when identifiers are empty', async () => {
    await setup();
    customer.set(
      buildCustomer({
        identifiers: [],
        metadata: {},
      }),
    );
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(CustomerProfileComponent);
    fixture.detectChanges();

    expect(fixture.nativeElement.textContent).toContain('No channel identifiers');
  });

  it('shows "No metadata" when metadata is empty', async () => {
    await setup();
    customer.set(
      buildCustomer({
        metadata: {},
      }),
    );
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(CustomerProfileComponent);
    fixture.detectChanges();

    expect(fixture.nativeElement.textContent).toContain('No metadata');
  });

  it('shows all identifier and metadata items when both have values', async () => {
    await setup();
    customer.set(
      buildCustomer({
        identifiers: [
          { id: 'id-1', channel: 'email', identifier: 'sara@example.com' },
          { id: 'id-2', channel: 'whatsapp', identifier: '+201001234567' },
          { id: 'id-3', channel: 'telegram', identifier: '@sara_t' },
        ],
        metadata: { plan: 'enterprise', region: 'EMEA', tier: 'gold' },
      }),
    );
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(CustomerProfileComponent);
    fixture.detectChanges();

    const text = fixture.nativeElement.textContent as string;
    expect(text).not.toContain('No channel identifiers');
    expect(text).not.toContain('No metadata');
    expect(text).toContain('sara@example.com');
    expect(text).toContain('@sara_t');
    expect(text).toContain('enterprise');
    expect(text).toContain('EMEA');
    expect(text).toContain('gold');
  });

  it('shows has_more indicator when there are more conversations', async () => {
    await setup();
    customer.set(buildCustomer());
    conversations.set([buildConversation()]);
    hasMoreConversations.set(true);
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(CustomerProfileComponent);
    fixture.detectChanges();

    expect(fixture.nativeElement.textContent).toContain('Showing 1 most recent conversation.');
  });

  describe('permissions', () => {
    it('hides the edit button when viewer lacks customers.manage', async () => {
      await setup();
      mockPermissions.has.mockReturnValue(false);
      customer.set(buildCustomer());
      await TestBed.compileComponents();
      const fixture = TestBed.createComponent(CustomerProfileComponent);
      fixture.detectChanges();

      const editBtn = Array.from(
        fixture.nativeElement.querySelectorAll('button') as NodeListOf<HTMLButtonElement>,
      ).find((btn) => btn.textContent?.trim() === 'Edit');
      expect(editBtn).toBeUndefined();
    });

    it('shows the edit button when agent has customers.manage', async () => {
      await setup();
      customer.set(buildCustomer());
      await TestBed.compileComponents();
      const fixture = TestBed.createComponent(CustomerProfileComponent);
      fixture.detectChanges();

      const editBtn = Array.from(
        fixture.nativeElement.querySelectorAll('button') as NodeListOf<HTMLButtonElement>,
      ).find((btn) => btn.textContent?.trim() === 'Edit');
      expect(editBtn).toBeTruthy();
    });

    it('opens edit dialog when clicking Edit', async () => {
      await setup();
      customer.set(buildCustomer());
      await TestBed.compileComponents();
      const fixture = TestBed.createComponent(CustomerProfileComponent);
      fixture.detectChanges();

      const editBtn = Array.from(
        fixture.nativeElement.querySelectorAll('button') as NodeListOf<HTMLButtonElement>,
      ).find((btn) => btn.textContent?.trim() === 'Edit')!;
      editBtn.click();
      fixture.detectChanges();
      // The dialog is in a `@defer` block: its chunk loads first.
      await fixture.whenStable();
      fixture.detectChanges();

      expect(fixture.nativeElement.querySelector('app-customer-dialog')).toBeTruthy();
    });
  });

  describe('update submission', () => {
    it('refreshes profile data after successful update', async () => {
      await setup();
      mockApi.updateCustomer.mockReturnValue(of({ data: buildCustomer() }));
      customer.set(buildCustomer());
      customerId.set('customer-1');
      await TestBed.compileComponents();
      const fixture = TestBed.createComponent(CustomerProfileComponent);
      fixture.detectChanges();

      const editBtn = Array.from(
        fixture.nativeElement.querySelectorAll('button') as NodeListOf<HTMLButtonElement>,
      ).find((btn) => btn.textContent?.trim() === 'Edit')!;
      editBtn.click();
      fixture.detectChanges();

      const submitBtn = Array.from(
        fixture.nativeElement.querySelectorAll('button') as NodeListOf<HTMLButtonElement>,
      ).find((btn) => btn.textContent?.trim() === 'Save changes')!;
      submitBtn.click();
      fixture.detectChanges();

      expect(mockApi.updateCustomer).toHaveBeenCalledWith('customer-1', expect.any(Object));
      expect(loadProfile).toHaveBeenCalledWith('customer-1');
      expect(fixture.nativeElement.querySelector('app-customer-dialog')).toBeNull();
    });

    it('retains server errors when update fails', async () => {
      await setup();
      mockApi.updateCustomer.mockReturnValue(
        throwError(() => ({
          code: 'validation_failed',
          message: 'Validation failed',
          status: 422,
          details: [{ field: 'displayName', code: 'too_short', message: 'Name is too short' }],
        })),
      );
      customer.set(buildCustomer());
      customerId.set('customer-1');
      await TestBed.compileComponents();
      const fixture = TestBed.createComponent(CustomerProfileComponent);
      fixture.detectChanges();

      const editBtn = Array.from(
        fixture.nativeElement.querySelectorAll('button') as NodeListOf<HTMLButtonElement>,
      ).find((btn) => btn.textContent?.trim() === 'Edit')!;
      editBtn.click();
      fixture.detectChanges();

      const submitBtn = Array.from(
        fixture.nativeElement.querySelectorAll('button') as NodeListOf<HTMLButtonElement>,
      ).find((btn) => btn.textContent?.trim() === 'Save changes')!;
      submitBtn.click();
      fixture.detectChanges();

      // A field shows the text for its error code, never the API's own message.
      expect(fixture.nativeElement.textContent).toContain('This value is not valid.');
      expect(fixture.nativeElement.textContent).not.toContain('Name is too short');
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      expect((fixture.componentInstance as any).dialogSubmitting()).toBe(false);
    });

    it('keeps typed values on a stale-version conflict while showing current profile', async () => {
      await setup();
      const original = buildCustomer();
      customer.set(original);
      customerId.set('customer-1');
      mockApi.updateCustomer.mockReturnValue(
        throwError(() => ({
          code: 'version_conflict',
          message: 'Changed elsewhere',
          status: 409,
          details: [
            {
              code: 'version_conflict',
              message: 'Changed elsewhere',
              current: {
                id: 'customer-1',
                version: 2,
                display_name: 'Updated elsewhere',
                email: original.email,
                phone: original.phone,
                channels: original.channels,
                identifiers: original.identifiers,
                metadata: original.metadata,
                legal_hold: false,
                created_at: original.createdAt,
                updated_at: '2026-07-13T12:00:00Z',
              },
            },
          ],
        })),
      );
      await TestBed.compileComponents();
      const fixture = TestBed.createComponent(CustomerProfileComponent);
      fixture.detectChanges();
      fixture.nativeElement.querySelector('button').click();
      fixture.detectChanges();
      await fixture.whenStable();
      fixture.detectChanges();
      const name = fixture.nativeElement.querySelector(
        'input[formControlName="displayName"]',
      ) as HTMLInputElement;
      name.value = 'My local edit';
      name.dispatchEvent(new Event('input'));
      fixture.detectChanges();
      const save = Array.from(
        fixture.nativeElement.querySelectorAll('button') as NodeListOf<HTMLButtonElement>,
      ).find((button) => button.textContent?.includes('Save changes'))!;
      save.click();
      fixture.detectChanges();

      expect(mockApi.updateCustomer).toHaveBeenCalledWith(
        'customer-1',
        expect.objectContaining({ version: 1 }),
      );
      expect(replaceCustomer).toHaveBeenCalledWith(
        expect.objectContaining({ version: 2, displayName: 'Updated elsewhere' }),
      );
      expect(name.value).toBe('My local edit');
      const status = fixture.nativeElement.querySelector('[aria-live="polite"]');
      expect(status?.closest('app-customer-dialog')).toBeTruthy();
      expect(status?.textContent).toContain('Your edits are still in the form');
    });

    it('ignores a malformed current customer in a stale-version conflict', async () => {
      await setup();
      customer.set(buildCustomer());
      customerId.set('customer-1');
      mockApi.updateCustomer.mockReturnValue(
        throwError(() => ({
          code: 'version_conflict',
          status: 409,
          message: 'Changed elsewhere',
          details: [
            { code: 'version_conflict', message: 'Changed elsewhere', current: { id: 'bad' } },
          ],
        })),
      );
      await TestBed.compileComponents();
      const fixture = TestBed.createComponent(CustomerProfileComponent);
      fixture.detectChanges();
      fixture.nativeElement.querySelector('button').click();
      fixture.detectChanges();
      await fixture.whenStable();
      fixture.detectChanges();
      const name = fixture.nativeElement.querySelector(
        'input[formControlName="displayName"]',
      ) as HTMLInputElement;
      name.value = 'My local edit';
      name.dispatchEvent(new Event('input'));
      fixture.detectChanges();
      const save = Array.from(
        fixture.nativeElement.querySelectorAll('button') as NodeListOf<HTMLButtonElement>,
      ).find((button) => button.textContent?.includes('Save changes'))!;
      save.click();
      fixture.detectChanges();
      expect(replaceCustomer).not.toHaveBeenCalled();
    });

    it('shows the legal-hold message without treating it as a stale-version conflict', async () => {
      await setup();
      customer.set(buildCustomer());
      customerId.set('customer-1');
      mockApi.updateCustomer.mockReturnValue(
        throwError(() => ({
          code: 'legal_hold_active',
          message: 'Backend detail must not be rendered',
          status: 409,
        })),
      );
      await TestBed.compileComponents();
      const fixture = TestBed.createComponent(CustomerProfileComponent);
      fixture.detectChanges();
      const edit = Array.from(
        fixture.nativeElement.querySelectorAll('button') as NodeListOf<HTMLButtonElement>,
      ).find((button) => button.textContent?.trim() === 'Edit')!;
      edit.click();
      fixture.detectChanges();
      await fixture.whenStable();
      fixture.detectChanges();
      const save = Array.from(
        fixture.nativeElement.querySelectorAll('button') as NodeListOf<HTMLButtonElement>,
      ).find((button) => button.textContent?.includes('Save changes'))!;
      save.click();
      fixture.detectChanges();

      expect(fixture.nativeElement.textContent).toContain(
        'This customer is under legal hold. Clear the hold before changing preserved customer information.',
      );
      expect(fixture.nativeElement.textContent).not.toContain(
        'Backend detail must not be rendered',
      );
      expect(fixture.nativeElement.textContent).not.toContain('The latest profile is loaded');
      expect(replaceCustomer).not.toHaveBeenCalled();
    });

    it('closes the edit dialog when the route customer changes', async () => {
      const routeParams = new Subject<ParamMap>();
      await setup({ paramMap: routeParams.asObservable() });
      customer.set(buildCustomer());
      await TestBed.compileComponents();
      const fixture = TestBed.createComponent(CustomerProfileComponent);
      routeParams.next(convertToParamMap({ id: 'customer-1' }));
      fixture.detectChanges();
      const edit = Array.from(
        fixture.nativeElement.querySelectorAll('button') as NodeListOf<HTMLButtonElement>,
      ).find((button) => button.textContent?.trim() === 'Edit')!;
      edit.click();
      fixture.detectChanges();
      await fixture.whenStable();
      fixture.detectChanges();
      expect(
        fixture.nativeElement.querySelector('input[formControlName="displayName"]'),
      ).toBeTruthy();

      routeParams.next(convertToParamMap({ id: 'customer-2' }));
      fixture.detectChanges();
      expect(fixture.nativeElement.querySelector('app-customer-dialog')).toBeNull();
      expect(loadProfile).toHaveBeenLastCalledWith('customer-2');
    });
  });
});
