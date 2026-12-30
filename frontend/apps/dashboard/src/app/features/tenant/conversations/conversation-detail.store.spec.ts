import { TestBed } from '@angular/core/testing';
import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { of, Subject, throwError } from 'rxjs';
import { provideRouter } from '@angular/router';
import { provideZonelessChangeDetection } from '@angular/core';
import {
  AddMessagePayload,
  ConversationDetail,
  ConversationStatus,
  Message,
} from '../../../core/api/tenant-api.models';
import { RealtimeService, SseEvent } from '../../../core/realtime/realtime.service';
import { ConversationsApiService } from './conversations-api.service';
import { ConversationDetailStore } from './conversation-detail.store';
import { APP_CONFIG } from '../../../core/config/app-config';

describe('ConversationDetailStore', () => {
  let api: {
    get: ReturnType<typeof vi.fn>;
    getTimeline: ReturnType<typeof vi.fn>;
    getToolActivity: ReturnType<typeof vi.fn>;
    addMessage: ReturnType<typeof vi.fn>;
    patch: ReturnType<typeof vi.fn>;
    setConversationAiHandling: ReturnType<typeof vi.fn>;
  };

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
      id: 'msg3',
      kind: 'reply',
      sender: { type: 'member', displayName: 'Alice', membershipId: 'm1' },
      loggedBy: null,
      body: 'Third message',
      createdAt: '2026-07-13T10:05:00Z',
    },
    {
      id: 'msg2',
      kind: 'customer',
      sender: { type: 'customer', displayName: 'Maya Chen' },
      loggedBy: null,
      body: 'Second message',
      createdAt: '2026-07-13T10:03:00Z',
    },
    {
      id: 'msg1',
      kind: 'note',
      sender: { type: 'member', displayName: 'Alice', membershipId: 'm1' },
      loggedBy: null,
      body: 'Internal note',
      createdAt: '2026-07-13T10:00:00Z',
    },
  ];

  let events$: Subject<SseEvent>;

  beforeEach(() => {
    events$ = new Subject<SseEvent>();
    api = {
      get: vi.fn(),
      getTimeline: vi.fn(),
      getToolActivity: vi.fn(),
      addMessage: vi.fn(),
      patch: vi.fn(),
      setConversationAiHandling: vi.fn(),
    };
    TestBed.configureTestingModule({
      providers: [
        provideRouter([]),
        provideZonelessChangeDetection(),
        ConversationDetailStore,
        { provide: ConversationsApiService, useValue: api },
        {
          provide: RealtimeService,
          useValue: { events: () => events$.asObservable() },
        },
      ],
    });
  });

  it('starts with empty state', () => {
    const store = TestBed.inject(ConversationDetailStore);
    expect(store.conversation()).toBeNull();
    expect(store.timelinePages()).toEqual([]);
    expect(store.loading()).toBe(false);
    expect(store.loadingTimeline()).toBe(false);
    expect(store.submitting()).toBe(false);
    expect(store.error()).toBeNull();
    expect(store.timelineError()).toBeNull();
  });

  it('keeps the escalation returned by the human AI-handling response', async () => {
    const current = {
      ...mockConversation,
      escalation: {
        id: 'e-old',
        conversationId: 'c1',
        reason: 'previous',
        requiredSkills: [],
        status: 'queued' as const,
        routing: null,
        escalatedAt: '2026-07-13T09:00:00Z',
        closedAt: null,
      },
    };
    api.get.mockReturnValue(of({ data: current }));
    api.getTimeline.mockReturnValue(of({ data: { items: [], nextCursor: null, hasMore: false } }));
    api.getToolActivity.mockReturnValue(of({ data: { items: [] } }));
    api.setConversationAiHandling.mockReturnValue(
      of({
        data: {
          ...current,
          escalation: {
            id: 'e-human',
            conversationId: 'c1',
            reason: 'human requested',
            requiredSkills: [],
            status: 'queued' as const,
            routing: null,
            escalatedAt: '2026-07-13T10:00:00Z',
            closedAt: null,
          },
        },
      }),
    );

    const store = TestBed.inject(ConversationDetailStore);
    store.load('c1');
    await vi.waitFor(() => expect(store.conversation()).toBeTruthy());
    store.setAiHandling('c1', 'human');

    expect(store.conversation()?.escalation?.id).toBe('e-human');
  });

  it('loads conversation and first timeline page', async () => {
    api.get.mockReturnValue(of({ data: mockConversation }));
    api.getTimeline.mockReturnValue(
      of({
        data: {
          items: mockMessages,
          nextCursor: 'cursor-next',
          hasMore: true,
        },
      }),
    );
    api.getToolActivity.mockReturnValue(of({ data: { items: [] } }));

    const store = TestBed.inject(ConversationDetailStore);
    store.load('c1');

    await vi.waitFor(() => {
      expect(store.conversation()).toEqual(mockConversation);
      expect(store.timelinePages().length).toBe(1);
      expect(store.timelinePages()[0].items).toEqual(mockMessages);
      expect(store.loading()).toBe(false);
      expect(store.loadingTimeline()).toBe(false);
    });
  });

  it('hasMoreTimeline is true when first page has more', async () => {
    api.get.mockReturnValue(of({ data: mockConversation }));
    api.getTimeline.mockReturnValue(
      of({
        data: { items: mockMessages, nextCursor: 'cursor-next', hasMore: true },
      }),
    );
    api.getToolActivity.mockReturnValue(of({ data: { items: [] } }));

    const store = TestBed.inject(ConversationDetailStore);
    store.load('c1');

    await vi.waitFor(() => {
      expect(store.hasMoreTimeline()).toBe(true);
    });
  });

  it('loadOlder prepends without reordering', async () => {
    api.get.mockReturnValue(of({ data: mockConversation }));
    api.getTimeline
      .mockReturnValueOnce(
        of({
          data: {
            items: [mockMessages[0]],
            nextCursor: 'cursor-older',
            hasMore: true,
          },
        }),
      )
      .mockReturnValueOnce(
        of({
          data: {
            items: [mockMessages[1], mockMessages[2]],
            nextCursor: null,
            hasMore: false,
          },
        }),
      );
    api.getToolActivity.mockReturnValue(of({ data: { items: [] } }));

    const store = TestBed.inject(ConversationDetailStore);
    store.load('c1');

    await vi.waitFor(() => {
      expect(store.timelinePages().length).toBe(1);
    });

    store.loadOlder('c1');

    await vi.waitFor(() => {
      expect(store.timelinePages().length).toBe(2);
      // timeline computed property flattens and sorts ascending
      const timeline = store.timeline();
      expect(timeline.length).toBe(3);
      // check chronological order
      for (let i = 1; i < timeline.length; i++) {
        expect(new Date(timeline[i].createdAt).getTime()).toBeGreaterThanOrEqual(
          new Date(timeline[i - 1].createdAt).getTime(),
        );
      }
    });
  });

  it('track submitting state during addMessage', async () => {
    api.get.mockReturnValue(of({ data: mockConversation }));
    api.getTimeline.mockReturnValue(of({ data: { items: [], nextCursor: null, hasMore: false } }));
    api.getToolActivity.mockReturnValue(of({ data: { items: [] } }));
    api.addMessage.mockReturnValue(
      of({
        data: {
          message: mockMessages[0],
          conversation: {
            status: 'open' as ConversationStatus,
            lastActivityAt: '2026-07-13T11:00:00Z',
            version: 2,
          },
        },
      }),
    );

    const store = TestBed.inject(ConversationDetailStore);
    store.load('c1');

    await vi.waitFor(() => {
      expect(store.conversation()).toBeTruthy();
    });

    const payload: AddMessagePayload = { kind: 'reply', body: 'Hello' };
    store.addMessage('c1', payload);

    // The synchronous mock completes immediately, so submitting cycles through
    // true → false; verify the final state is idle
    await vi.waitFor(() => {
      expect(store.submitting()).toBe(false);
    });
    expect(store.timelinePages().length).toBeGreaterThanOrEqual(1);
    expect(store.conversation()?.version).toBe(2);
  });

  it('copies the conversation version after adding an internal note', async () => {
    api.get.mockReturnValue(of({ data: mockConversation }));
    api.getTimeline.mockReturnValue(of({ data: { items: [], nextCursor: null, hasMore: false } }));
    api.getToolActivity.mockReturnValue(of({ data: { items: [] } }));
    api.addMessage.mockReturnValue(
      of({
        data: {
          message: mockMessages[0],
          conversation: {
            status: 'open' as ConversationStatus,
            lastActivityAt: '2026-07-13T11:00:00Z',
            version: 2,
          },
        },
      }),
    );

    const store = TestBed.inject(ConversationDetailStore);
    store.load('c1');
    await vi.waitFor(() => expect(store.conversation()).toBeTruthy());
    store.addMessage('c1', { kind: 'note', body: 'Internal note' });

    expect(store.conversation()?.version).toBe(2);
    expect(store.conversation()?.status).toBe(mockConversation.status);
    expect(store.conversation()?.lastActivityAt).toBe(mockConversation.lastActivityAt);
  });

  it('replaces stale conversation state after a 409 and sends the store version', async () => {
    api.get.mockReturnValue(of({ data: mockConversation }));
    api.getTimeline.mockReturnValue(of({ data: { items: [], nextCursor: null, hasMore: false } }));
    api.getToolActivity.mockReturnValue(of({ data: { items: [] } }));
    const current = {
      id: 'c1',
      version: 2,
      customer: { id: 'cu1', display_name: 'Maya Chen' },
      channel: 'web_chat',
      status: 'resolved',
      assignee: { membership_id: 'm1', display_name: 'Alice', active: true },
      last_message: null,
      last_activity_at: '2026-07-13T10:00:00Z',
      created_at: '2026-07-13T09:00:00Z',
      participants: [],
    };
    api.patch.mockReturnValue(
      throwError(() => ({
        code: 'version_conflict',
        message: 'Changed elsewhere',
        status: 409,
        details: [{ code: 'version_conflict', message: 'Changed elsewhere', current }],
      })),
    );

    const store = TestBed.inject(ConversationDetailStore);
    store.load('c1');
    await vi.waitFor(() => expect(store.conversation()).toBeTruthy());
    store.patchStatus('c1', 'pending');

    expect(api.patch).toHaveBeenCalledWith('c1', { status: 'pending', version: 1 });
    expect(store.conversation()?.version).toBe(2);
    expect(store.conversation()?.status).toBe('resolved');
    expect(store.conflictReason()).toBe('status');
  });

  it('reports a rejected combined patch without replacing an already newer conversation', async () => {
    api.get.mockReturnValue(of({ data: mockConversation }));
    api.getTimeline.mockReturnValue(of({ data: { items: [], nextCursor: null, hasMore: false } }));
    api.getToolActivity.mockReturnValue(of({ data: { items: [] } }));
    api.addMessage.mockReturnValue(
      of({
        data: {
          message: mockMessages[0],
          conversation: {
            status: 'open' as ConversationStatus,
            lastActivityAt: '2026-07-13T11:00:00Z',
            version: 3,
          },
        },
      }),
    );
    api.patch.mockReturnValue(
      throwError(() => ({
        code: 'version_conflict',
        message: 'Changed elsewhere',
        status: 409,
        details: [
          {
            code: 'version_conflict',
            current: {
              id: 'c1',
              version: 2,
              customer: { id: 'cu1', display_name: 'Maya Chen' },
              channel: 'web_chat',
              status: 'resolved',
              assignee: null,
              last_message: null,
              last_activity_at: '2026-07-13T10:05:00Z',
              created_at: '2026-07-13T09:00:00Z',
              participants: [],
            },
          },
        ],
      })),
    );

    const store = TestBed.inject(ConversationDetailStore);
    store.load('c1');
    await vi.waitFor(() => expect(store.conversation()).toBeTruthy());
    store.addMessage('c1', { kind: 'reply', body: 'Sent while PATCH was pending' });
    const newerConversation = store.conversation();
    store.patchStatus('c1', 'pending');

    expect(store.conversation()).toBe(newerConversation);
    expect(store.conversation()?.version).toBe(3);
    expect(store.error()?.code).toBe('version_conflict');
    expect(store.conflictReason()).toBe('multiple');
  });

  it('ignores a conflict snapshot for another conversation or an older version', async () => {
    api.get.mockReturnValue(of({ data: mockConversation }));
    api.getTimeline.mockReturnValue(of({ data: { items: [], nextCursor: null, hasMore: false } }));
    api.getToolActivity.mockReturnValue(of({ data: { items: [] } }));
    const store = TestBed.inject(ConversationDetailStore);
    store.load('c1');
    await vi.waitFor(() => expect(store.conversation()).toBeTruthy());

    const current = {
      id: 'c2',
      version: 3,
      customer: { id: 'cu1', display_name: 'Other conversation' },
      channel: 'web_chat',
      status: 'resolved',
      assignee: null,
      last_message: null,
      last_activity_at: '2026-07-13T12:00:00Z',
      created_at: '2026-07-13T09:00:00Z',
      participants: [],
    };
    api.patch.mockReturnValue(
      throwError(() => ({
        code: 'version_conflict',
        message: 'Changed elsewhere',
        status: 409,
        details: [{ current }],
      })),
    );
    store.patchStatus('c1', 'pending');
    expect(store.conversation()).toEqual(mockConversation);
    expect(store.conflictReason()).toBeNull();

    api.patch.mockReturnValue(
      throwError(() => ({
        code: 'version_conflict',
        message: 'Changed elsewhere',
        status: 409,
        details: [{ current: { ...current, id: 'c1', version: 1 } }],
      })),
    );
    store.patchStatus('c1', 'pending');
    expect(store.conversation()).toEqual(mockConversation);
    expect(store.conflictReason()).toBeNull();
  });

  it('reloads the timeline after a conflict with new activity and keeps the conflict notice', async () => {
    api.get.mockReturnValue(of({ data: mockConversation }));
    api.getTimeline
      .mockReturnValueOnce(of({ data: { items: [], nextCursor: null, hasMore: false } }))
      .mockReturnValueOnce(
        of({ data: { items: [mockMessages[0]], nextCursor: null, hasMore: false } }),
      );
    api.getToolActivity.mockReturnValue(of({ data: { items: [] } }));
    const current = {
      id: 'c1',
      version: 2,
      customer: { id: 'cu1', display_name: 'Maya Chen' },
      channel: 'web_chat',
      status: 'open',
      assignee: { membership_id: 'm1', display_name: 'Alice', active: true },
      last_message: null,
      last_activity_at: '2026-07-13T10:05:00Z',
      created_at: '2026-07-13T09:00:00Z',
      participants: [],
    };
    api.patch.mockReturnValue(
      throwError(() => ({
        code: 'version_conflict',
        message: 'Changed elsewhere',
        status: 409,
        details: [{ current }],
      })),
    );
    const store = TestBed.inject(ConversationDetailStore);
    store.load('c1');
    await vi.waitFor(() => expect(store.conversation()).toBeTruthy());
    store.patchStatus('c1', 'pending');

    expect(store.conflictReason()).toBe('activity');
    expect(api.getTimeline).toHaveBeenCalledTimes(2);
    expect(store.timeline()).toEqual([mockMessages[0]]);
    expect(store.conflictReason()).toBe('activity');
  });

  it('keeps a reply sent while the conflict timeline reload is in flight', async () => {
    const reload = new Subject<{
      data: { items: Message[]; nextCursor: string | null; hasMore: boolean };
    }>();
    api.get.mockReturnValue(of({ data: mockConversation }));
    api.getTimeline
      .mockReturnValueOnce(of({ data: { items: [], nextCursor: null, hasMore: false } }))
      .mockReturnValueOnce(reload);
    api.getToolActivity.mockReturnValue(of({ data: { items: [] } }));
    api.addMessage.mockReturnValue(
      of({
        data: {
          message: mockMessages[0],
          conversation: {
            status: 'open' as ConversationStatus,
            lastActivityAt: '2026-07-13T11:00:00Z',
            version: 3,
          },
        },
      }),
    );
    api.patch.mockReturnValue(
      throwError(() => ({
        code: 'version_conflict',
        message: 'Changed elsewhere',
        status: 409,
        details: [
          {
            current: {
              id: 'c1',
              version: 2,
              customer: { id: 'cu1', display_name: 'Maya Chen' },
              channel: 'web_chat',
              status: 'open',
              assignee: { membership_id: 'm1', display_name: 'Alice', active: true },
              last_message: null,
              last_activity_at: '2026-07-13T10:05:00Z',
              created_at: '2026-07-13T09:00:00Z',
              participants: [],
            },
          },
        ],
      })),
    );
    const store = TestBed.inject(ConversationDetailStore);
    store.load('c1');
    await vi.waitFor(() => expect(store.conversation()).toBeTruthy());
    store.patchStatus('c1', 'pending');

    expect(api.getTimeline).toHaveBeenCalledTimes(2);
    store.addMessage('c1', { kind: 'reply', body: 'Concurrent reply' });
    reload.next({ data: { items: [mockMessages[1]], nextCursor: null, hasMore: false } });

    expect(store.timeline().map((message) => message.id)).toEqual(['msg2', 'msg3']);
    expect(store.conflictReason()).toBe('activity');
  });

  it('uses a generic conflict reason when the snapshot has no detected field differences', async () => {
    api.get.mockReturnValue(of({ data: mockConversation }));
    api.getTimeline.mockReturnValue(of({ data: { items: [], nextCursor: null, hasMore: false } }));
    api.getToolActivity.mockReturnValue(of({ data: { items: [] } }));
    const store = TestBed.inject(ConversationDetailStore);
    store.load('c1');
    await vi.waitFor(() => expect(store.conversation()).toBeTruthy());
    api.patch.mockReturnValue(
      throwError(() => ({
        code: 'version_conflict',
        message: 'Changed elsewhere',
        status: 409,
        details: [
          {
            current: {
              id: 'c1',
              version: 2,
              customer: { id: 'cu1', display_name: 'Maya Chen' },
              channel: 'web_chat',
              status: 'open',
              assignee: { membership_id: 'm1', display_name: 'Alice', active: true },
              last_message: null,
              last_activity_at: '2026-07-13T10:00:00Z',
              created_at: '2026-07-13T09:00:00Z',
              participants: [],
            },
          },
        ],
      })),
    );
    store.patchStatus('c1', 'pending');
    expect(store.conflictReason()).toBe('multiple');
  });

  it('sets error when addMessage fails', async () => {
    api.get.mockReturnValue(of({ data: mockConversation }));
    api.getTimeline.mockReturnValue(of({ data: { items: [], nextCursor: null, hasMore: false } }));
    api.getToolActivity.mockReturnValue(of({ data: { items: [] } }));
    api.addMessage.mockReturnValue(throwError(() => new Error('Send failed')));

    const store = TestBed.inject(ConversationDetailStore);
    store.load('c1');

    await vi.waitFor(() => {
      expect(store.conversation()).toBeTruthy();
    });

    const payload: AddMessagePayload = { kind: 'reply', body: 'Hello' };
    store.addMessage('c1', payload);

    await vi.waitFor(() => {
      expect(store.submitting()).toBe(false);
      expect(store.error()).toMatchObject({ code: 'unknown_error' });
    });
  });
});

describe('ConversationDetailStore reload HTTP behavior', () => {
  it('refetches detail for the still-open conversation without reopening it', () => {
    TestBed.configureTestingModule({
      providers: [
        provideHttpClient(),
        provideHttpClientTesting(),
        provideRouter([]),
        provideZonelessChangeDetection(),
        { provide: APP_CONFIG, useValue: { apiBaseUrl: '/api/v1' } },
        ConversationDetailStore,
        ConversationsApiService,
        { provide: RealtimeService, useValue: { events: () => new Subject<SseEvent>() } },
      ],
    });
    const store = TestBed.inject(ConversationDetailStore);
    const http = TestBed.inject(HttpTestingController);
    const detailWire = {
      id: 'c1',
      version: 1,
      customer: { id: 'cu1', display_name: 'Maya Chen' },
      channel: 'web_chat',
      status: 'open',
      assignee: null,
      last_message: null,
      last_activity_at: '2026-07-13T10:00:00Z',
      created_at: '2026-07-13T09:00:00Z',
      participants: [],
      legal_hold: false,
      legal_hold_since: null,
      escalation: null,
    };

    store.openConversation('c1');
    http.expectOne('/api/v1/tenant/conversations/c1').flush({ data: detailWire });
    http.expectOne('/api/v1/tenant/conversations/c1/messages').flush({
      data: [],
      pagination: { next_cursor: null, has_more: false },
    });
    http.expectOne('/api/v1/tenant/conversations/c1/tool-activity').flush({ items: [] });

    store.reloadConversation('c1');
    const reloadedDetail = http.expectOne('/api/v1/tenant/conversations/c1');
    expect(store.conversation()?.version).toBe(1);
    reloadedDetail.flush({ data: { ...detailWire, version: 2, legal_hold: true } });

    expect(store.conversation()?.version).toBe(2);
    expect(store.conversation()?.legalHold).toBe(true);
    http.verify();
    TestBed.resetTestingModule();
  });
});
