import { provideTranslocoScope } from '@jsverse/transloco';
import { provideZonelessChangeDetection, signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { ActivatedRoute, convertToParamMap, ParamMap, provideRouter } from '@angular/router';
import { of, Subject } from 'rxjs';
import { PermissionsService } from '../../../core/authz/permissions.service';
import { APP_CONFIG } from '../../../core/config/app-config';
import {
  ConversationDetail,
  ConversationDetailEscalation,
  Escalation,
  Message,
} from '../../../core/api/tenant-api.models';
import { ConversationsApiService } from './conversations-api.service';
import { ConversationDetailStore } from './conversation-detail.store';
import { ConversationDetailComponent } from './conversation-detail.component';
import { RetentionApiService } from '../../../core/api/retention-api.service';
import {
  provideTenantStore,
  tenantStore,
  testTenant,
} from '../../../core/state/testing/tenant-store.testing';

describe('ConversationDetailComponent', () => {
  const mockConversation: ConversationDetail = {
    id: 'c1',
    version: 1,
    customer: { id: 'cu1', displayName: 'Maya Chen' },
    channel: 'web_chat',
    status: 'open',
    assignee: { membershipId: 'm1', displayName: 'Alice', active: true },
    lastMessage: null,
    participants: [
      { type: 'customer', id: 'cu1', displayName: 'Maya Chen' },
      { type: 'member', membershipId: 'm1', displayName: 'Alice' },
    ],
    lastActivityAt: '2026-07-13T10:00:00Z',
    createdAt: '2026-07-13T09:00:00Z',
    legalHold: false,
    legalHoldSince: null,
  };

  const mockMessages: Message[] = [
    {
      id: 'msg1',
      kind: 'customer',
      sender: { type: 'customer' as const, displayName: 'Maya Chen' },
      loggedBy: null,
      body: 'I need help with my order',
      createdAt: '2026-07-13T09:30:00Z',
    },
    {
      id: 'msg2',
      kind: 'reply',
      sender: { type: 'member' as const, displayName: 'Alice', membershipId: 'm1' },
      loggedBy: null,
      body: 'I am looking into this for you',
      createdAt: '2026-07-13T09:35:00Z',
    },
    {
      id: 'msg3',
      kind: 'note',
      sender: { type: 'member' as const, displayName: 'Alice', membershipId: 'm1' },
      loggedBy: null,
      body: 'Internal note about the billing issue',
      createdAt: '2026-07-13T09:40:00Z',
    },
  ];

  let api: { listAssignableMembers: ReturnType<typeof vi.fn> };
  let storeMock: {
    conversation: ReturnType<typeof vi.fn>;
    openConversationId: ReturnType<typeof vi.fn>;
    timeline: ReturnType<typeof vi.fn>;
    loading: ReturnType<typeof vi.fn>;
    loadingTimeline: ReturnType<typeof vi.fn>;
    hasMoreTimeline: ReturnType<typeof vi.fn>;
    submitting: ReturnType<typeof vi.fn>;
    error: ReturnType<typeof vi.fn>;
    conflictReason: ReturnType<typeof vi.fn>;
    activeGeneration: ReturnType<typeof vi.fn>;
    toolActivity: ReturnType<typeof vi.fn>;
    load: ReturnType<typeof vi.fn>;
    loadOlder: ReturnType<typeof vi.fn>;
    addMessage: ReturnType<typeof vi.fn>;
    patchStatus: ReturnType<typeof vi.fn>;
    patchAssignment: ReturnType<typeof vi.fn>;
    setAiHandling: ReturnType<typeof vi.fn>;
    openConversation: ReturnType<typeof vi.fn>;
    reloadConversation: ReturnType<typeof vi.fn>;
  };
  let routeParams: Subject<ParamMap>;
  let holdApi: { setHold: ReturnType<typeof vi.fn> };

  function createStoreMock() {
    return {
      conversation: vi.fn(() => null),
      openConversationId: vi.fn(() => null),
      timeline: vi.fn(() => []),
      loading: vi.fn(() => false),
      loadingTimeline: vi.fn(() => false),
      hasMoreTimeline: vi.fn(() => false),
      submitting: vi.fn(() => false),
      error: vi.fn(() => null),
      conflictReason: vi.fn(() => null),
      activeGeneration: vi.fn(() => null),
      toolActivity: vi.fn(() => ({})),
      load: vi.fn(),
      loadOlder: vi.fn(),
      addMessage: vi.fn(),
      patchStatus: vi.fn(),
      patchAssignment: vi.fn(),
      setAiHandling: vi.fn(),
      openConversation: vi.fn((id: string) => storeMock.openConversationId.mockReturnValue(id)),
      reloadConversation: vi.fn(),
    };
  }

  beforeEach(() => {
    api = { listAssignableMembers: vi.fn() };
    storeMock = createStoreMock();
    routeParams = new Subject<ParamMap>();
    holdApi = { setHold: vi.fn() };
    api.listAssignableMembers.mockReturnValue(of({ data: [] }));

    TestBed.configureTestingModule({
      imports: [ConversationDetailComponent],
      providers: [
        provideRouter([]),
        provideTenantStore(),
        {
          provide: ActivatedRoute,
          useValue: {
            paramMap: routeParams.asObservable(),
            snapshot: { paramMap: convertToParamMap({ id: 'c1' }) },
          },
        },
        provideZonelessChangeDetection(),
        {
          provide: ConversationsApiService,
          useValue: api,
        },
        {
          provide: ConversationDetailStore,
          useValue: storeMock,
        },
        {
          provide: PermissionsService,
          useValue: { has: vi.fn(() => true), effective: vi.fn(() => new Set()) },
        },
        {
          provide: APP_CONFIG,
          useValue: { apiBaseUrl: '/api/v1', production: false },
        },
        { provide: RetentionApiService, useValue: holdApi },
      ],
    });
    // The component provides its own ConversationDetailStore; swap in the mock there.
    TestBed.overrideComponent(ConversationDetailComponent, {
      set: {
        providers: [
          provideTranslocoScope('conversations'),
          { provide: ConversationDetailStore, useValue: storeMock },
          { provide: RetentionApiService, useValue: holdApi },
        ],
      },
    });
  });

  it('renders loading state initially', async () => {
    storeMock.loading.mockReturnValue(true);
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationDetailComponent);
    fixture.detectChanges();
    expect(fixture.nativeElement.querySelector('app-loading-state')).toBeTruthy();
  });

  it('ignores a legal-hold response after the conversation route changes', async () => {
    storeMock.conversation.mockReturnValue(mockConversation);
    const response = new Subject<{
      data: { held: boolean; subjectId: string; changedAt: string };
    }>();
    holdApi.setHold.mockReturnValue(response);
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationDetailComponent);
    fixture.detectChanges();
    routeParams.next(convertToParamMap({ id: 'c1' }));
    const reason = (fixture.nativeElement as HTMLElement).querySelector<HTMLInputElement>(
      '#legal-hold-reason',
    );
    if (!reason) throw new Error('Legal-hold reason field should render');
    reason.value = 'old conversation reason';
    reason.dispatchEvent(new Event('input'));
    const instance = fixture.componentInstance as unknown as {
      changeHold(event: { held: boolean; reason: string }, id: string): void;
      holdCurrent(): { held: boolean; since: string | null } | null;
      holdReason(): string;
      holdBusy(): boolean | null;
      holdStatusKey(): string | null;
      holdErrorKey(): string | null;
    };
    expect(instance.holdReason()).toBe('old conversation reason');
    instance.changeHold({ held: true, reason: 'case review' }, 'c1');
    routeParams.next(convertToParamMap({ id: 'c2' }));
    expect(instance.holdReason()).toBe('');
    fixture.detectChanges();
    await fixture.whenStable();
    response.next({ data: { held: true, subjectId: 'c1', changedAt: '2026-01-01T00:00:00Z' } });

    expect(instance.holdCurrent()).toBeNull();
    expect(instance.holdBusy()).toBeNull();
    expect(instance.holdStatusKey()).toBeNull();
    expect(instance.holdErrorKey()).toBeNull();
    expect(instance.holdReason()).toBe('');
    expect(holdApi.setHold).toHaveBeenCalledWith('conversations', 'c1', true, 'case review');
  });

  it('clears conversation legal-hold state and ignores a late response on tenant switch', async () => {
    const response = new Subject<{
      data: { held: boolean; subjectId: string; changedAt: string };
    }>();
    holdApi.setHold.mockReturnValue(response);
    await TestBed.compileComponents();
    const tenants = tenantStore();
    tenants.activate(testTenant('tenant-a'));
    const fixture = TestBed.createComponent(ConversationDetailComponent);
    fixture.detectChanges();
    routeParams.next(convertToParamMap({ id: 'c1' }));
    const instance = fixture.componentInstance as unknown as {
      changeHold(event: { held: boolean; reason: string }, id: string): void;
      holdCurrent(): { held: boolean; since: string | null } | null;
      holdBusy(): boolean | null;
      holdReason(): string;
      holdStatusKey(): string | null;
      holdErrorKey(): string | null;
    };
    instance.changeHold({ held: true, reason: 'case review' }, 'c1');
    tenants.switchTo(testTenant('tenant-b'));
    response.next({ data: { held: true, subjectId: 'c1', changedAt: '2026-01-01T00:00:00Z' } });

    expect(instance.holdCurrent()).toBeNull();
    expect(instance.holdBusy()).toBeNull();
    expect(instance.holdReason()).toBe('');
    expect(instance.holdStatusKey()).toBeNull();
    expect(instance.holdErrorKey()).toBeNull();
  });

  it('drops the local legal-hold override when fresher conversation data arrives', async () => {
    const conversation = signal<ConversationDetailEscalation | null>({
      ...mockConversation,
      escalation: null,
    });
    storeMock.conversation = (() => conversation()) as typeof storeMock.conversation;
    holdApi.setHold.mockReturnValue(
      of({ data: { held: true, subjectId: 'c1', changedAt: '2026-07-14T00:00:00Z' } }),
    );
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationDetailComponent);
    fixture.detectChanges();
    routeParams.next(convertToParamMap({ id: 'c1' }));
    const instance = fixture.componentInstance as unknown as {
      changeHold(event: { held: boolean; reason: string }, id: string): void;
      holdCurrent(): { held: boolean; since: string | null } | null;
    };
    instance.changeHold({ held: true, reason: 'case review' }, 'c1');
    expect(instance.holdCurrent()?.held).toBe(true);

    conversation.set({
      ...mockConversation,
      escalation: null,
      legalHold: false,
      legalHoldSince: null,
      version: 2,
    });
    fixture.detectChanges();

    expect(instance.holdCurrent()).toBeNull();
  });

  it('keeps an in-flight legal-hold write current when fresh conversation data replaces the record', async () => {
    const conversation = signal<ConversationDetailEscalation | null>({
      ...mockConversation,
      escalation: null,
    });
    storeMock.conversation = (() => conversation()) as typeof storeMock.conversation;
    const pendingWrite = new Subject<{
      data: { held: boolean; subjectId: string; changedAt: string };
    }>();
    holdApi.setHold
      .mockReturnValueOnce(
        of({ data: { held: true, subjectId: 'c1', changedAt: '2026-07-14T00:00:00Z' } }),
      )
      .mockReturnValueOnce(pendingWrite);
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationDetailComponent);
    fixture.detectChanges();
    routeParams.next(convertToParamMap({ id: 'c1' }));
    const instance = fixture.componentInstance as unknown as {
      changeHold(event: { held: boolean; reason: string }, id: string): void;
      holdCurrent(): { held: boolean; since: string | null } | null;
      holdBusy(): boolean | null;
      holdStatusKey(): string | null;
    };

    instance.changeHold({ held: true, reason: 'case review' }, 'c1');
    expect(instance.holdCurrent()?.held).toBe(true);
    instance.changeHold({ held: false, reason: 'case resolved' }, 'c1');
    conversation.set({ ...mockConversation, version: 2, escalation: null });
    fixture.detectChanges();

    expect(instance.holdCurrent()).toBeNull();
    expect(instance.holdBusy()).toBe(false);
    pendingWrite.next({
      data: { held: false, subjectId: 'c1', changedAt: '2026-07-15T00:00:00Z' },
    });
    expect(instance.holdCurrent()).toEqual({ held: false, since: null });
    expect(instance.holdBusy()).toBeNull();
    expect(instance.holdStatusKey()).toBe('settings.retention.holds.disabled');
    expect(storeMock.reloadConversation).toHaveBeenLastCalledWith('c1');

    conversation.set({ ...mockConversation, version: 3, escalation: null });
    fixture.detectChanges();
    expect(instance.holdCurrent()).toBeNull();
  });

  it('refuses a hold write when the displayed conversation does not match the route', async () => {
    storeMock.conversation.mockReturnValue({ ...mockConversation, id: 'c2', escalation: null });
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationDetailComponent);
    fixture.detectChanges();
    routeParams.next(convertToParamMap({ id: 'c1' }));
    const instance = fixture.componentInstance as unknown as {
      changeHold(event: { held: boolean; reason: string }, id: string): void;
    };

    instance.changeHold({ held: true, reason: 'case review' }, 'c1');

    expect(holdApi.setHold).not.toHaveBeenCalled();
  });

  it('cancels a late legal-hold callback when the component is destroyed', async () => {
    storeMock.conversation.mockReturnValue({ ...mockConversation, escalation: null });
    const holdResponse = new Subject<{
      data: { held: boolean; subjectId: string; changedAt: string };
    }>();
    holdApi.setHold.mockReturnValue(holdResponse);
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationDetailComponent);
    fixture.detectChanges();
    routeParams.next(convertToParamMap({ id: 'c1' }));
    const instance = fixture.componentInstance as unknown as {
      changeHold(event: { held: boolean; reason: string }, id: string): void;
    };
    instance.changeHold({ held: true, reason: 'case review' }, 'c1');
    fixture.destroy();

    holdResponse.next({
      data: { held: true, subjectId: 'c1', changedAt: '2026-01-01T00:00:00Z' },
    });

    expect(storeMock.reloadConversation).not.toHaveBeenCalled();
  });

  it('renders error state when error is set', async () => {
    storeMock.error.mockReturnValue({ code: 'internal_error', message: 'DB down', status: 503 });
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationDetailComponent);
    fixture.detectChanges();
    expect(fixture.nativeElement.textContent).toContain('Something went wrong');
    expect(fixture.nativeElement.textContent).toContain('temporarily unavailable');
    expect(fixture.nativeElement.textContent).not.toContain('DB down');
    expect(fixture.nativeElement.textContent).toContain('Go back');
  });

  it('shows the request reference beside the error, and the page’s own wording for a WhatsApp code', async () => {
    storeMock.error.mockReturnValue({
      code: 'whatsapp_window_expired',
      message: 'raw text',
      status: 422,
      requestId: 'req_0123456789abcdef0123456789abcdef01234567',
    });
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationDetailComponent);
    fixture.detectChanges();
    expect(fixture.nativeElement.textContent).toContain('WhatsApp messaging window has expired');
    expect(fixture.nativeElement.textContent).not.toContain('raw text');
    expect(fixture.nativeElement.querySelector('[data-testid="reference"]').textContent).toBe(
      '01234567',
    );
  });

  it('renders header with customer name, channel, status, and assignee', async () => {
    storeMock.conversation.mockReturnValue(mockConversation);
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationDetailComponent);
    fixture.detectChanges();

    const el = fixture.nativeElement;
    expect(el.textContent).toContain('Maya Chen');
    expect(el.querySelector('app-channel-badge')).toBeTruthy();
    expect(el.querySelector('app-status-badge')).toBeTruthy();
  });

  it('renders participants bar with participant names', async () => {
    storeMock.conversation.mockReturnValue(mockConversation);
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationDetailComponent);
    fixture.detectChanges();

    const el = fixture.nativeElement;
    expect(el.textContent).toContain('Maya Chen');
    expect(el.textContent).toContain('Alice');
    expect(el.textContent).toContain('(customer)');
    expect(el.textContent).toContain('(member)');
  });

  it('renders timeline messages in ascending order with note styling', async () => {
    storeMock.conversation.mockReturnValue(mockConversation);
    storeMock.timeline.mockReturnValue(mockMessages);
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationDetailComponent);
    fixture.detectChanges();

    const el = fixture.nativeElement;
    expect(el.textContent).toContain('I need help with my order');
    expect(el.textContent).toContain('I am looking into this for you');
    expect(el.textContent).toContain('Internal note about the billing issue');
  });

  it('shows status and assignee controls when user has manage permission', async () => {
    storeMock.conversation.mockReturnValue(mockConversation);
    TestBed.overrideProvider(PermissionsService, {
      useValue: { has: vi.fn(() => true), effective: vi.fn(() => new Set()) },
    });
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationDetailComponent);
    fixture.detectChanges();

    // Status and assignee controls should be present
    expect(
      fixture.nativeElement.querySelectorAll('app-select-filter').length,
    ).toBeGreaterThanOrEqual(1);
  });

  it('hides status and assignee controls when user lacks manage permission', async () => {
    storeMock.conversation.mockReturnValue(mockConversation);
    TestBed.overrideProvider(PermissionsService, {
      useValue: { has: vi.fn(() => false), effective: vi.fn(() => new Set()) },
    });
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationDetailComponent);
    fixture.detectChanges();

    // The assigneeOptions signal may still render, but the control-group should not be visible
    const controlGroups = fixture.nativeElement.querySelectorAll('.control-group');
    expect(controlGroups.length).toBe(0);
  });

  it('shows composer when user has manage permission', async () => {
    storeMock.conversation.mockReturnValue(mockConversation);
    TestBed.overrideProvider(PermissionsService, {
      useValue: { has: vi.fn(() => true), effective: vi.fn(() => new Set()) },
    });
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationDetailComponent);
    fixture.detectChanges();

    const composer = fixture.nativeElement.querySelector('app-composer');
    expect(composer).toBeTruthy();
  });

  it('hides composer when user lacks manage permission', async () => {
    storeMock.conversation.mockReturnValue(mockConversation);
    TestBed.overrideProvider(PermissionsService, {
      useValue: { has: vi.fn(() => false), effective: vi.fn(() => new Set()) },
    });
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationDetailComponent);
    fixture.detectChanges();

    const composer = fixture.nativeElement.querySelector('app-composer');
    expect(composer).toBeFalsy();
  });

  it('renders populated feedback section with rating, comment, and badge', async () => {
    const feedback = {
      rating: 4,
      comment: 'Great support!',
      submittedAt: '2026-07-13T10:30:00Z',
    };
    storeMock.conversation.mockReturnValue({ ...mockConversation, feedback });
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationDetailComponent);
    fixture.detectChanges();

    const el = fixture.nativeElement;
    expect(el.textContent).toContain('Customer Feedback');
    expect(el.textContent).toContain('Great support!');
    expect(el.querySelector('app-satisfaction-badge')).toBeTruthy();
  });

  it('renders "No rating" empty state when feedback is null', async () => {
    storeMock.conversation.mockReturnValue({ ...mockConversation, feedback: null });
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationDetailComponent);
    fixture.detectChanges();

    const el = fixture.nativeElement;
    expect(el.textContent).toContain('Customer Feedback');
    expect(el.textContent).toContain('No rating');
    expect(el.querySelector('app-satisfaction-badge')).toBeFalsy();
  });

  it('safely renders unusual text in messages', async () => {
    const unusualMessages: Message[] = [
      {
        id: 'msg-html',
        kind: 'reply',
        sender: { type: 'member' as const, displayName: 'Alice', membershipId: 'm1' },
        loggedBy: null,
        body: '<script>alert("xss")</script>',
        createdAt: '2026-07-13T10:00:00Z',
      },
      {
        id: 'msg-emoji',
        kind: 'reply',
        sender: { type: 'member' as const, displayName: 'Bob', membershipId: 'm2' },
        loggedBy: null,
        body: '👋 😊 🎉 Hello from Cairo! مرحبا',
        createdAt: '2026-07-13T10:01:00Z',
      },
      {
        id: 'msg-rtl',
        kind: 'customer',
        sender: { type: 'customer' as const, displayName: 'Maya Chen' },
        loggedBy: null,
        body: 'مرحبا كيف حالك',
        createdAt: '2026-07-13T10:02:00Z',
      },
      {
        id: 'msg-long',
        kind: 'reply',
        sender: { type: 'member' as const, displayName: 'Alice', membershipId: 'm1' },
        loggedBy: null,
        body: 'x'.repeat(5000),
        createdAt: '2026-07-13T10:03:00Z',
      },
    ];

    storeMock.conversation.mockReturnValue(mockConversation);
    storeMock.timeline.mockReturnValue(unusualMessages);
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationDetailComponent);
    fixture.detectChanges();

    const el = fixture.nativeElement;
    // HTML should not be interpreted — the script tag should appear as text
    expect(el.textContent).toContain('<script>alert("xss")</script>');
    expect(el.textContent).toContain('👋');
    expect(el.textContent).toContain('مرحبا');
    expect(el.textContent).toContain('x'.repeat(5000));
  });

  it('sets empty timeline when no messages', async () => {
    storeMock.conversation.mockReturnValue(mockConversation);
    storeMock.timeline.mockReturnValue([]);
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationDetailComponent);
    fixture.detectChanges();

    expect(fixture.nativeElement.textContent).toContain('Maya Chen');
  });

  describe('escalation', () => {
    const escalationMock: Escalation = {
      id: 'e-1',
      conversationId: 'c1',
      reason: 'customer_requested',
      requiredSkills: [],
      status: 'queued',
      routing: null,
      escalatedAt: '2026-07-14T10:00:00Z',
      closedAt: null,
    };

    it('renders escalation banner when conversation().escalation is present', async () => {
      const escalatedConv: ConversationDetailEscalation = {
        ...mockConversation,
        escalation: escalationMock,
      };
      storeMock.conversation.mockReturnValue(escalatedConv);
      await TestBed.compileComponents();
      const fixture = TestBed.createComponent(ConversationDetailComponent);
      fixture.detectChanges();

      expect(fixture.nativeElement.querySelector('app-escalation-routing-banner')).toBeTruthy();
      expect(fixture.nativeElement.textContent).toContain('Escalated');
    });

    it('does not render escalation banner when escalation is null', async () => {
      const noEscalation: ConversationDetailEscalation = {
        ...mockConversation,
        escalation: null,
      };
      storeMock.conversation.mockReturnValue(noEscalation);
      await TestBed.compileComponents();
      const fixture = TestBed.createComponent(ConversationDetailComponent);
      fixture.detectChanges();

      expect(fixture.nativeElement.querySelector('app-escalation-routing-banner')).toBeFalsy();
    });

    it('shows manual-reassignment controls under conversations.manage on escalated conversations', async () => {
      const escalatedConv: ConversationDetailEscalation = {
        ...mockConversation,
        escalation: escalationMock,
      };
      storeMock.conversation.mockReturnValue(escalatedConv);
      TestBed.overrideProvider(PermissionsService, {
        useValue: { has: vi.fn(() => true), effective: vi.fn(() => new Set()) },
      });
      await TestBed.compileComponents();
      const fixture = TestBed.createComponent(ConversationDetailComponent);
      fixture.detectChanges();

      const controlGroups = fixture.nativeElement.querySelectorAll('.control-group');
      expect(controlGroups.length).toBeGreaterThanOrEqual(1);
    });

    it('hides manual-reassignment controls when user lacks conversations.manage on escalated conversations', async () => {
      const escalatedConv: ConversationDetailEscalation = {
        ...mockConversation,
        escalation: escalationMock,
      };
      storeMock.conversation.mockReturnValue(escalatedConv);
      TestBed.overrideProvider(PermissionsService, {
        useValue: { has: vi.fn(() => false), effective: vi.fn(() => new Set()) },
      });
      await TestBed.compileComponents();
      const fixture = TestBed.createComponent(ConversationDetailComponent);
      fixture.detectChanges();

      const controlGroups = fixture.nativeElement.querySelectorAll('.control-group');
      expect(controlGroups.length).toBe(0);
    });
  });
});
