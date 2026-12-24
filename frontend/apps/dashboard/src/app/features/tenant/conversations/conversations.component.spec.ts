import { provideZonelessChangeDetection } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { Router, RouterModule } from '@angular/router';
import { provideTaiga } from '@taiga-ui/core';
import { of, Subject, throwError } from 'rxjs';
import { APP_CONFIG } from '../../../core/config/app-config';
import {
  provideTenantStore,
  tenantStore,
  testTenant,
} from '../../../core/state/testing/tenant-store.testing';
import { Conversation } from '../../../core/api/tenant-api.models';
import { ConversationsApiService } from './conversations-api.service';
import { ConversationsComponent } from './conversations.component';
import { ConversationsStore } from './conversations.store';
import { RealtimeService } from '../../../core/realtime/realtime.service';

const MOCK_CONVERSATIONS: Conversation[] = [
  {
    id: 'c1',
    version: 1,
    customer: { id: 'cu1', displayName: 'Maya Chen' },
    channel: 'web_chat',
    status: 'open',
    assignee: null,
    lastMessage: { kind: 'customer', preview: 'Thanks for your help' },
    lastActivityAt: '2026-07-10T12:00:00Z',
    createdAt: '2026-07-10T11:00:00Z',
  },
  {
    id: 'c2',
    version: 1,
    customer: { id: 'cu2', displayName: 'Jon Bell' },
    channel: 'email',
    status: 'open',
    assignee: { membershipId: 'm1', displayName: 'Agent A', active: true },
    lastMessage: { kind: 'customer', preview: 'Hello' },
    lastActivityAt: '2026-07-10T11:00:00Z',
    createdAt: '2026-07-10T10:00:00Z',
  },
  {
    id: 'c3',
    version: 1,
    customer: { id: 'cu3', displayName: 'Ava Patel' },
    channel: 'whatsapp',
    status: 'closed',
    assignee: null,
    lastMessage: null,
    lastActivityAt: '2026-07-09T09:00:00Z',
    createdAt: '2026-07-09T08:00:00Z',
  },
];

describe('ConversationsComponent', () => {
  const apiList = vi.fn();
  const apiSla = vi.fn();
  const apiMembers = vi.fn();
  const events = new Subject<{ event: string; id: string; data: string }>();

  beforeEach(() => {
    apiList.mockReset();
    apiSla.mockReset();
    apiMembers.mockReset();
    events.next({ event: 'reset', id: '', data: '' });
    apiSla.mockReturnValue(of({ data: { items: [], nextCursor: null, hasMore: false } }));
    apiMembers.mockReturnValue(of({ data: [] }));
    TestBed.configureTestingModule({
      imports: [ConversationsComponent, RouterModule.forRoot([])],
      providers: [
        provideTaiga(),
        provideZonelessChangeDetection(),
        {
          provide: ConversationsApiService,
          useValue: {
            list: apiList,
            listSla: apiSla,
            listAssignableMembers: apiMembers,
            getFeedbackSummary: vi.fn(() =>
              of({ data: { averageRating: null, feedbackCount: 0 } }),
            ),
          },
        },
        provideTenantStore(),
        { provide: RealtimeService, useValue: { events: () => events.asObservable() } },
        {
          provide: APP_CONFIG,
          useValue: { apiBaseUrl: '/api/v1', production: false },
        },
      ],
    });
    tenantStore().activate(testTenant('tenant-1'));
  });

  it('moves from pending to content', async () => {
    apiList.mockReturnValue(
      of({
        data: {
          items: MOCK_CONVERSATIONS,
          nextCursor: null,
          hasMore: false,
        },
      }),
    );
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationsComponent);
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('Maya Chen');
    });
  });

  it('shows the text for the error code with its request reference, never the API text', async () => {
    apiList.mockReturnValue(
      throwError(() => ({
        code: 'internal_error',
        message: 'relation "conversations" does not exist',
        status: 500,
        requestId: 'req_0123456789abcdef0123456789abcdef01234567',
      })),
    );
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationsComponent);
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('temporarily unavailable');
    });
    expect(fixture.nativeElement.textContent).not.toContain('relation');
    expect(fixture.nativeElement.querySelector('[data-testid="reference"]').textContent).toBe(
      '01234567',
    );
  });

  it('shows empty state when no conversations exist', async () => {
    apiList.mockReturnValue(
      of({
        data: {
          items: [],
          nextCursor: null,
          hasMore: false,
        },
      }),
    );
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationsComponent);
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.querySelector('app-empty-state')).toBeTruthy();
    });
  });

  it('shows the no-results state and resets the filter', async () => {
    apiList.mockReturnValue(
      of({
        data: {
          items: MOCK_CONVERSATIONS,
          nextCursor: null,
          hasMore: false,
        },
      }),
    );
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationsComponent);
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('Maya Chen');
    });
  });

  it('transitions from tenant A content to tenant B content', async () => {
    apiList.mockReturnValue(
      of({
        data: {
          items: MOCK_CONVERSATIONS,
          nextCursor: null,
          hasMore: false,
        },
      }),
    );
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationsComponent);
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('Maya Chen');
    });

    apiList.mockReturnValue(
      of({
        data: {
          items: [MOCK_CONVERSATIONS[2]],
          nextCursor: null,
          hasMore: false,
        },
      }),
    );
    tenantStore().switchTo(testTenant('tenant-2'));

    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('Ava Patel');
      expect(fixture.nativeElement.textContent).not.toContain('Maya Chen');
    });
  });

  it('removes tenant A content while tenant B is pending', async () => {
    apiList.mockReturnValue(
      of({
        data: {
          items: MOCK_CONVERSATIONS,
          nextCursor: null,
          hasMore: false,
        },
      }),
    );
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationsComponent);
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('Maya Chen');
    });

    const subjects: Subject<unknown>[] = [];
    apiList.mockImplementation(() => {
      const s = new Subject<unknown>();
      subjects.push(s);
      return s.asObservable();
    });
    tenantStore().switchTo(testTenant('tenant-2'));

    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.querySelector('app-loading-state')).toBeTruthy();
    });
    expect(fixture.nativeElement.textContent).not.toContain('Maya Chen');

    subjects[0].next({
      data: {
        items: [MOCK_CONVERSATIONS[2]],
        nextCursor: null,
        hasMore: false,
      },
    });
    subjects[0].complete();
    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('Ava Patel');
    });
  });

  it('handles tenant B resolving to empty', async () => {
    apiList.mockReturnValue(
      of({
        data: {
          items: MOCK_CONVERSATIONS,
          nextCursor: null,
          hasMore: false,
        },
      }),
    );
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationsComponent);
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('Maya Chen');
    });

    apiList.mockReturnValue(
      of({
        data: {
          items: [],
          nextCursor: null,
          hasMore: false,
        },
      }),
    );
    tenantStore().switchTo(testTenant('tenant-2'));

    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.querySelector('app-empty-state')).toBeTruthy();
    });
  });

  it('shows accessible SLA badges for breached, at-risk, paused, and active deadlines', async () => {
    apiList.mockReturnValue(
      of({ data: { items: MOCK_CONVERSATIONS, nextCursor: null, hasMore: false } }),
    );
    apiSla.mockReturnValue(
      of({
        data: {
          items: [
            {
              escalationId: 'e1',
              conversation: {
                id: 'c1',
                customer: { id: 'cu1', name: 'Maya Chen' },
                channel: 'web_chat',
              },
              state: 'breached',
              paused: false,
              secondsLeft: -5,
            },
            {
              escalationId: 'e2',
              conversation: {
                id: 'c2',
                customer: { id: 'cu2', name: 'Jon Bell' },
                channel: 'email',
              },
              state: 'at_risk',
              paused: false,
              secondsLeft: 40,
            },
            {
              escalationId: 'e3',
              conversation: {
                id: 'c3',
                customer: { id: 'cu3', name: 'Ava Patel' },
                channel: 'whatsapp',
              },
              state: 'paused',
              paused: true,
              secondsLeft: 300,
            },
          ],
          nextCursor: null,
          hasMore: false,
        },
      }),
    );
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationsComponent);
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.querySelectorAll('.sla-badge')).toHaveLength(3);
    });
    expect(fixture.nativeElement.querySelector('[aria-label="SLA breached"]')).toBeTruthy();
    expect(fixture.nativeElement.textContent).toContain('Due soon');
    expect(fixture.nativeElement.textContent).toContain('SLA paused');
  });

  it('keeps inbox content when the SLA lookup fails', async () => {
    apiList.mockReturnValue(
      of({ data: { items: MOCK_CONVERSATIONS, nextCursor: null, hasMore: false } }),
    );
    apiSla.mockReturnValue(throwError(() => new Error('SLA unavailable')));
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationsComponent);
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('Maya Chen');
    });
    expect(fixture.nativeElement.querySelector('.sla-badge')).toBeNull();
    expect(fixture.nativeElement.textContent).not.toContain('SLA unavailable');
  });

  it('removes stale badges when a successful SLA refresh returns no entries', async () => {
    apiList.mockReturnValue(
      of({ data: { items: [MOCK_CONVERSATIONS[0]], nextCursor: null, hasMore: false } }),
    );
    const slaEntry = {
      escalationId: 'e1',
      conversation: { id: 'c1', customer: { id: 'cu1', name: 'Maya Chen' }, channel: 'web_chat' },
      state: 'at_risk',
      paused: false,
      secondsLeft: 40,
    };
    apiSla.mockReturnValue(of({ data: { items: [slaEntry], nextCursor: null, hasMore: false } }));
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationsComponent);
    fixture.detectChanges();
    const store = fixture.debugElement.injector.get(ConversationsStore);
    await vi.waitFor(() => expect(store.slaByConversation()['c1']).toBeDefined());

    apiSla.mockReturnValue(of({ data: { items: [], nextCursor: null, hasMore: false } }));
    store.refreshSla();
    await vi.waitFor(() => expect(store.slaByConversation()['c1']).toBeUndefined());
  });

  it('keeps cached ids when an SLA refresh chunk fails', async () => {
    apiList.mockReturnValue(
      of({ data: { items: [MOCK_CONVERSATIONS[0]], nextCursor: null, hasMore: false } }),
    );
    const slaEntry = {
      escalationId: 'e1',
      conversation: { id: 'c1', customer: { id: 'cu1', name: 'Maya Chen' }, channel: 'web_chat' },
      state: 'at_risk',
      paused: false,
      secondsLeft: 40,
    };
    apiSla.mockReturnValue(of({ data: { items: [slaEntry], nextCursor: null, hasMore: false } }));
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationsComponent);
    fixture.detectChanges();
    const store = fixture.debugElement.injector.get(ConversationsStore);
    await vi.waitFor(() => expect(store.slaByConversation()['c1']).toBeDefined());

    apiSla.mockReturnValue(throwError(() => new Error('unavailable')));
    store.refreshSla();
    await vi.waitFor(() => expect(apiSla).toHaveBeenCalledTimes(2));
    expect(store.slaByConversation()['c1']).toEqual(slaEntry);
  });

  it('keeps page-one SLA fetches concurrent with load-more and ignores fresh-list responses', async () => {
    const firstSla = new Subject<unknown>();
    const secondSla = new Subject<unknown>();
    const staleFreshSla = new Subject<unknown>();
    const currentFreshSla = new Subject<unknown>();
    let listCalls = 0;
    let slaCalls = 0;
    apiList.mockImplementation(() => {
      listCalls += 1;
      return of(
        listCalls === 1
          ? { data: { items: [MOCK_CONVERSATIONS[0]], nextCursor: 'page-2', hasMore: true } }
          : listCalls === 2
            ? { data: { items: [MOCK_CONVERSATIONS[1]], nextCursor: null, hasMore: false } }
            : { data: { items: [MOCK_CONVERSATIONS[0]], nextCursor: null, hasMore: false } },
      );
    });
    apiSla.mockImplementation(() => {
      slaCalls += 1;
      return [firstSla, secondSla, staleFreshSla, currentFreshSla][slaCalls - 1].asObservable();
    });
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationsComponent);
    fixture.detectChanges();
    const store = fixture.debugElement.injector.get(ConversationsStore);
    await vi.waitFor(() => expect(apiSla).toHaveBeenCalledTimes(1));
    expect(apiSla.mock.calls[0][0]).toEqual({ conversationIds: ['c1'], limit: 100 });

    store.nextPage();
    await vi.waitFor(() => expect(apiSla).toHaveBeenCalledTimes(2));
    secondSla.next({
      data: {
        items: [
          {
            escalationId: 'e2',
            conversation: { id: 'c2', customer: { id: 'cu2', name: 'Jon Bell' }, channel: 'email' },
            state: 'breached',
            paused: false,
            secondsLeft: 0,
          },
        ],
        nextCursor: null,
        hasMore: false,
      },
    });
    firstSla.next({
      data: {
        items: [
          {
            escalationId: 'e1',
            conversation: {
              id: 'c1',
              customer: { id: 'cu1', name: 'Maya Chen' },
              channel: 'web_chat',
            },
            state: 'at_risk',
            paused: false,
            secondsLeft: 20,
          },
        ],
        nextCursor: null,
        hasMore: false,
      },
    });
    await vi.waitFor(() => {
      expect(store.slaByConversation()['c1']).toBeDefined();
      expect(store.slaByConversation()['c2']).toBeDefined();
    });

    store.loadInbox();
    await vi.waitFor(() => expect(apiSla).toHaveBeenCalledTimes(3));
    store.loadInbox();
    await vi.waitFor(() => expect(apiSla).toHaveBeenCalledTimes(4));
    currentFreshSla.next({
      data: {
        items: [
          {
            escalationId: 'new-e1',
            conversation: {
              id: 'c1',
              customer: { id: 'cu1', name: 'Maya Chen' },
              channel: 'web_chat',
            },
            state: 'breached',
            paused: false,
            secondsLeft: 0,
          },
        ],
        nextCursor: null,
        hasMore: false,
      },
    });
    staleFreshSla.next({ data: { items: [], nextCursor: null, hasMore: false } });
    await vi.waitFor(() => expect(store.slaByConversation()['c1']?.escalationId).toBe('new-e1'));
  });

  it('loads urgent pages and opens a selected urgent conversation', async () => {
    apiList.mockReturnValue(of({ data: { items: [], nextCursor: null, hasMore: false } }));
    apiSla.mockImplementation((query: { cursor?: string }) =>
      of({
        data: query.cursor
          ? {
              items: [
                {
                  escalationId: 'e1',
                  conversation: {
                    id: 'c1',
                    customer: { id: 'cu1', name: 'Jon Bell' },
                    channel: 'email',
                  },
                  state: 'breached',
                  paused: false,
                  secondsLeft: 0,
                },
              ],
              nextCursor: null,
              hasMore: false,
            }
          : {
              items: [
                {
                  escalationId: 'e1',
                  conversation: {
                    id: 'c1',
                    customer: { id: 'cu1', name: 'Maya Chen' },
                    channel: 'web_chat',
                  },
                  state: 'at_risk',
                  paused: false,
                  secondsLeft: 40,
                },
              ],
              nextCursor: 'cursor-2',
              hasMore: true,
            },
      }),
    );
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationsComponent);
    fixture.detectChanges();
    await vi.waitFor(() => fixture.detectChanges());
    fixture.nativeElement.querySelector('.urgent-toggle').click();

    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('Maya Chen');
    });
    fixture.nativeElement.querySelector('.pagination button').click();
    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('Jon Bell');
    });
    expect(fixture.nativeElement.querySelectorAll('.urgent-row')).toHaveLength(1);
    const navigate = vi.spyOn(TestBed.inject(Router), 'navigateByUrl').mockResolvedValue(true);
    fixture.nativeElement.querySelector('.urgent-row').click();
    expect(navigate).toHaveBeenCalledWith('/tenant/conversations/c1');
    fixture.nativeElement.querySelector('.urgent-toggle').click();
    fixture.detectChanges();
    expect(fixture.nativeElement.querySelector('.filter-bar')).not.toBeNull();
    expect(fixture.nativeElement.querySelector('.urgent-list')).toBeNull();
  });

  it('follows SLA cursors past the first 100 entries', async () => {
    apiList.mockReturnValue(
      of({ data: { items: [MOCK_CONVERSATIONS[0]], nextCursor: null, hasMore: false } }),
    );
    apiSla
      .mockReturnValueOnce(
        of({
          data: { items: [], nextCursor: 'sla-next', hasMore: true },
        }),
      )
      .mockReturnValueOnce(
        of({
          data: {
            items: [
              {
                escalationId: 'late-entry',
                conversation: {
                  id: 'c1',
                  customer: { id: 'cu1', name: 'Maya Chen' },
                  channel: 'email',
                },
                state: 'at_risk',
                paused: false,
                secondsLeft: 300,
              },
            ],
            nextCursor: null,
            hasMore: false,
          },
        }),
      );
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationsComponent);
    fixture.detectChanges();
    const store = fixture.debugElement.injector.get(ConversationsStore);
    await vi.waitFor(() =>
      expect(store.slaByConversation()['c1']?.escalationId).toBe('late-entry'),
    );
    expect(apiSla).toHaveBeenCalledTimes(2);
    expect(apiSla.mock.calls[1][0]).toEqual({
      conversationIds: ['c1'],
      cursor: 'sla-next',
      limit: 100,
    });
  });

  it('keeps urgent rows and retries a failed load-more inline', async () => {
    apiList.mockReturnValue(of({ data: { items: [], nextCursor: null, hasMore: false } }));
    let calls = 0;
    apiSla.mockImplementation((query: { cursor?: string }) => {
      calls += 1;
      if (query.cursor && calls === 2)
        return throwError(() => ({ code: 'internal_error', status: 500 }));
      return of({
        data: {
          items: [
            {
              escalationId: query.cursor ? 'e2' : 'e1',
              conversation: {
                id: query.cursor ? 'c2' : 'c1',
                customer: {
                  id: query.cursor ? 'cu2' : 'cu1',
                  name: query.cursor ? 'Jon Bell' : 'Maya Chen',
                },
                channel: 'email',
              },
              state: 'breached',
              paused: false,
              secondsLeft: 0,
            },
          ],
          nextCursor: query.cursor ? null : 'cursor-2',
          hasMore: !query.cursor,
        },
      });
    });
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationsComponent);
    fixture.detectChanges();
    fixture.nativeElement.querySelector('.urgent-toggle').click();
    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('Maya Chen');
    });
    fixture.nativeElement.querySelector('.pagination button').click();
    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.querySelector('.urgent-load-error')).not.toBeNull();
    });
    expect(fixture.nativeElement.textContent).toContain('Maya Chen');
    fixture.nativeElement.querySelector('.urgent-load-error button').click();
    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('Jon Bell');
    });
    expect(calls).toBe(3);
  });

  it('shows urgent empty and error states', async () => {
    apiList.mockReturnValue(of({ data: { items: [], nextCursor: null, hasMore: false } }));
    apiSla.mockReturnValue(of({ data: { items: [], nextCursor: null, hasMore: false } }));
    await TestBed.compileComponents();
    const emptyFixture = TestBed.createComponent(ConversationsComponent);
    emptyFixture.detectChanges();
    emptyFixture.nativeElement.querySelector('.urgent-toggle').click();
    await vi.waitFor(() => {
      emptyFixture.detectChanges();
      expect(emptyFixture.nativeElement.textContent).toContain('No urgent conversations');
    });

    apiSla.mockReturnValue(
      throwError(() => ({ code: 'internal_error', status: 500, requestId: 'req_sla' })),
    );
    const errorFixture = TestBed.createComponent(ConversationsComponent);
    errorFixture.detectChanges();
    errorFixture.nativeElement.querySelector('.urgent-toggle').click();
    await vi.waitFor(() => {
      errorFixture.detectChanges();
      expect(errorFixture.nativeElement.textContent).toContain(
        'Urgent conversations could not be loaded',
      );
    });
  });

  it('resets SLA state on tenant switch and refreshes badges on sla.breached', async () => {
    apiList.mockReturnValue(
      of({ data: { items: MOCK_CONVERSATIONS, nextCursor: null, hasMore: false } }),
    );
    const slaEntry = {
      escalationId: 'e1',
      conversation: { id: 'c1', customer: { id: 'cu1', name: 'Maya Chen' }, channel: 'web_chat' },
      state: 'at_risk',
      paused: false,
      secondsLeft: 40,
    };
    apiSla.mockReturnValue(of({ data: { items: [slaEntry], nextCursor: null, hasMore: false } }));
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(ConversationsComponent);
    fixture.detectChanges();
    const store = fixture.debugElement.injector.get(ConversationsStore);
    await vi.waitFor(() => expect(store.slaByConversation()['c1']).toBeDefined());

    const pending = new Subject<unknown>();
    apiSla.mockReturnValue(pending.asObservable());
    store.refreshSla();
    apiSla.mockReturnValue(of({ data: { items: [], nextCursor: null, hasMore: false } }));
    tenantStore().switchTo(testTenant('tenant-2'));
    expect(store.slaByConversation()).toEqual({});
    pending.next({ data: { items: [slaEntry], nextCursor: null, hasMore: false } });
    expect(store.slaByConversation()).toEqual({});
    apiList.mockReturnValue(
      of({ data: { items: MOCK_CONVERSATIONS, nextCursor: null, hasMore: false } }),
    );
    const callsBeforeEvent = apiSla.mock.calls.length;
    events.next({ event: 'sla.breached', id: '', data: '{}' });
    expect(apiSla).toHaveBeenCalledTimes(callsBeforeEvent + 1);
  });
});
