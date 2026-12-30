import { TestBed } from '@angular/core/testing';
import { firstValueFrom, of } from 'rxjs';
import { ApiService } from '../../../core/api/api.service';
import {
  AddMessagePayload,
  ConversationDetailWire,
  ConversationListQuery,
  conversationDetailFromWire,
  conversationFromWire,
  ConversationWire,
  CreateConversationPayload,
  MessageWire,
  messageFromWire,
  PatchConversationPayload,
} from '../../../core/api/tenant-api.models';
import { ConversationsApiService } from './conversations-api.service';

describe('ConversationsApiService', () => {
  let service: ConversationsApiService;
  let api: {
    get: ReturnType<typeof vi.fn>;
    post: ReturnType<typeof vi.fn>;
    patch: ReturnType<typeof vi.fn>;
  };

  beforeEach(() => {
    api = { get: vi.fn(), post: vi.fn(), patch: vi.fn() };
    TestBed.configureTestingModule({
      providers: [ConversationsApiService, { provide: ApiService, useValue: api }],
    });
    service = TestBed.inject(ConversationsApiService);
  });

  it('maps the root feedback summary DTO and normalizes an omitted rating', async () => {
    api.get.mockReturnValue(of({ data: { feedback_count: 4 } }));
    const result = await firstValueFrom(service.getFeedbackSummary());
    expect(api.get).toHaveBeenCalledWith('/tenant/feedback/summary');
    expect(result.data).toEqual({ averageRating: null, feedbackCount: 4 });
  });

  describe('list', () => {
    it('passes query params and maps wire response', async () => {
      const wire: ConversationWire = {
        id: 'c1',
        version: 1,
        customer: { id: 'cu1', display_name: 'Maya Chen' },
        channel: 'web_chat',
        status: 'open',
        assignee: null,
        last_message: null,
        last_activity_at: '2026-07-13T10:00:00Z',
        created_at: '2026-07-13T09:00:00Z',
        awaiting_ai_decision: false,
      };
      const response = {
        data: { data: [wire], pagination: { next_cursor: 'cursor-abc', has_more: true } },
        requestId: 'req-1',
      };
      api.get.mockReturnValue(of(response));

      const query: ConversationListQuery = { status: 'open', limit: 20 };
      const result = await firstValueFrom(service.list(query));

      expect(api.get).toHaveBeenCalled();
      const [url, params] = api.get.mock.calls[0];
      expect(url).toBe('/tenant/conversations');
      expect(params.toString()).toContain('status=open');
      expect(params.toString()).toContain('limit=20');
      expect(result.data).toEqual({
        items: [conversationFromWire(wire)],
        nextCursor: 'cursor-abc',
        hasMore: true,
      });
      expect(result.requestId).toBe('req-1');
    });

    it('passes cursor through to the API', async () => {
      const wire: ConversationWire = {
        id: 'c2',
        version: 1,
        customer: { id: 'cu2', display_name: 'Jon Bell' },
        channel: 'email',
        status: 'open',
        assignee: null,
        last_message: null,
        last_activity_at: '2026-07-13T09:00:00Z',
        created_at: '2026-07-13T08:00:00Z',
        awaiting_ai_decision: false,
      };
      api.get.mockReturnValue(
        of({
          data: { data: [wire], pagination: { next_cursor: null, has_more: false } },
        }),
      );

      await firstValueFrom(service.list({ cursor: 'cursor-prev' }));

      const params = api.get.mock.calls[0][1];
      expect(params.toString()).toContain('cursor=cursor-prev');
    });
  });

  describe('listAssignableMembers', () => {
    it('calls GET /tenant/members and returns the page items', async () => {
      const members = [
        {
          id: 'm1',
          userId: 'u1',
          displayName: 'Alice',
          email: 'alice@example.test',
          role: 'agent',
          status: 'active',
          joinedAt: '2026-07-13T09:00:00Z',
          skills: [],
          availability: 'available',
        },
      ];
      api.get.mockReturnValue(of({ data: { items: members, nextCursor: null, hasMore: false } }));

      const result = await firstValueFrom(service.listAssignableMembers());

      expect(api.get).toHaveBeenCalledWith('/tenant/members');
      expect(result.data).toEqual([{ ...members[0], skills: [] }]);
    });
  });

  describe('listSla', () => {
    it('passes conversation ids and maps the generated SLA response', async () => {
      api.get.mockReturnValue(
        of({
          data: {
            data: [
              {
                escalationId: 'e1',
                conversation: {
                  id: 'c1',
                  customer: { id: 'cu1', name: 'Maya Chen' },
                  channel: 'web_chat',
                },
                state: 'at_risk',
                paused: false,
                secondsLeft: 45,
              },
            ],
            pagination: { nextCursor: 'next', hasMore: true },
          },
        }),
      );

      const result = await firstValueFrom(service.listSla({ conversationIds: ['c1', 'c2'] }));
      const [url, params] = api.get.mock.calls[0];

      expect(url).toBe('/tenant/escalations/sla');
      expect(params.toString()).toBe('conversationIds=c1,c2');
      expect(result.data.items[0]?.conversation.id).toBe('c1');
      expect(result.data.nextCursor).toBe('next');
      expect(result.data.hasMore).toBe(true);
    });
  });

  describe('get', () => {
    it('fetches conversation detail by id and maps from wire', async () => {
      const wire: ConversationDetailWire = {
        id: 'c1',
        version: 1,
        customer: { id: 'cu1', display_name: 'Maya Chen' },
        channel: 'web_chat',
        status: 'open',
        assignee: { membership_id: 'm1', display_name: 'Alice', active: true },
        last_message: null,
        last_activity_at: '2026-07-13T10:00:00Z',
        created_at: '2026-07-13T09:00:00Z',
        awaiting_ai_decision: false,
        participants: [{ type: 'customer', id: 'cu1', display_name: 'Maya Chen' }],
        legal_hold: false,
        legal_hold_since: null,
      };
      api.get.mockReturnValue(of({ data: { data: wire }, requestId: 'req-detail' }));

      const result = await firstValueFrom(service.get('c1'));

      expect(api.get).toHaveBeenCalledWith('/tenant/conversations/c1');
      expect(result.data).toEqual({ ...conversationDetailFromWire(wire), escalation: null });
      expect(result.requestId).toBe('req-detail');
    });
  });

  describe('getTimeline', () => {
    it('fetches messages paginated without cursor', async () => {
      const msgWire: MessageWire = {
        id: 'msg1',
        kind: 'reply',
        sender: { type: 'agent', display_name: 'Alice', membership_id: 'm1' },
        logged_by: null,
        body: 'Hello',
        created_at: '2026-07-13T10:00:00Z',
      };
      api.get.mockReturnValue(
        of({
          data: {
            data: [msgWire],
            pagination: { next_cursor: null, has_more: false },
          },
          requestId: 'req-tl',
        }),
      );

      const result = await firstValueFrom(service.getTimeline('c1'));

      expect(api.get).toHaveBeenCalledWith('/tenant/conversations/c1/messages', undefined);
      expect(result.data).toEqual({
        items: [messageFromWire(msgWire)],
        nextCursor: null,
        hasMore: false,
      });
    });

    it('passes cursor param when provided', async () => {
      api.get.mockReturnValue(
        of({
          data: { data: [], pagination: { next_cursor: null, has_more: false } },
        }),
      );

      await firstValueFrom(service.getTimeline('c1', 'cursor-abc'));

      const [url, params] = api.get.mock.calls[0];
      expect(url).toBe('/tenant/conversations/c1/messages');
      expect(params.toString()).toContain('cursor=cursor-abc');
    });
  });

  describe('addMessage', () => {
    it('sends message payload and maps response', async () => {
      const payload: AddMessagePayload = {
        kind: 'reply',
        body: 'Looking into this',
      };
      const msgWire: MessageWire = {
        id: 'msg-new',
        kind: 'reply',
        sender: { type: 'agent', display_name: 'Alice', membership_id: 'm1' },
        logged_by: null,
        body: 'Looking into this',
        created_at: '2026-07-13T11:00:00Z',
      };
      api.post.mockReturnValue(
        of({
          data: {
            data: {
              message: msgWire,
              conversation: {
                status: 'open',
                last_activity_at: '2026-07-13T11:00:00Z',
                version: 2,
              },
            },
          },
          requestId: 'req-msg',
        }),
      );

      const result = await firstValueFrom(service.addMessage('c1', payload));

      expect(api.post).toHaveBeenCalledWith('/tenant/conversations/c1/messages', {
        kind: 'reply',
        body: 'Looking into this',
      });
      expect(result.data.message).toEqual(messageFromWire(msgWire));
      expect(result.data.conversation.status).toBe('open');
      expect(result.data.conversation.lastActivityAt).toBe('2026-07-13T11:00:00Z');
      expect(result.data.conversation.version).toBe(2);
    });
  });

  describe('patch', () => {
    it('sends status and assignment changes mapped to wire', async () => {
      const payload: PatchConversationPayload = {
        status: 'resolved',
        version: 1,
      };
      const detailWire: ConversationDetailWire = {
        id: 'c1',
        version: 1,
        customer: { id: 'cu1', display_name: 'Maya Chen' },
        channel: 'web_chat',
        status: 'resolved',
        assignee: null,
        last_message: null,
        last_activity_at: '2026-07-13T10:00:00Z',
        created_at: '2026-07-13T09:00:00Z',
        awaiting_ai_decision: false,
        participants: [],
        legal_hold: false,
        legal_hold_since: null,
      };
      api.patch.mockReturnValue(of({ data: { data: detailWire }, requestId: 'req-patch' }));

      const result = await firstValueFrom(service.patch('c1', payload));

      expect(api.patch).toHaveBeenCalledWith('/tenant/conversations/c1', {
        status: 'resolved',
        version: 1,
      });
      expect(result.data).toEqual(conversationDetailFromWire(detailWire));
    });

    it('sends null assigned_membership_id for unassignment', async () => {
      const payload: PatchConversationPayload = {
        assignedMembershipId: null,
        version: 1,
      };
      const detailWire: ConversationDetailWire = {
        id: 'c1',
        version: 1,
        customer: { id: 'cu1', display_name: 'Maya Chen' },
        channel: 'web_chat',
        status: 'open',
        assignee: null,
        last_message: null,
        last_activity_at: '2026-07-13T10:00:00Z',
        created_at: '2026-07-13T09:00:00Z',
        awaiting_ai_decision: false,
        participants: [],
        legal_hold: false,
        legal_hold_since: null,
      };
      api.patch.mockReturnValue(of({ data: { data: detailWire } }));

      await firstValueFrom(service.patch('c1', payload));

      expect(api.patch).toHaveBeenCalledWith('/tenant/conversations/c1', {
        assigned_membership_id: null,
        version: 1,
      });
    });
  });

  describe('setConversationAiHandling', () => {
    it('posts mode and maps response', async () => {
      const detailWire: ConversationDetailWire = {
        id: 'c1',
        version: 1,
        customer: { id: 'cu1', display_name: 'Maya Chen' },
        channel: 'web_chat',
        status: 'open',
        assignee: null,
        last_message: null,
        last_activity_at: '2026-07-13T10:00:00Z',
        created_at: '2026-07-13T09:00:00Z',
        awaiting_ai_decision: false,
        participants: [],
        ai_handling: 'platform_ai',
        legal_hold: false,
        legal_hold_since: null,
      };
      api.post.mockReturnValue(of({ data: { data: detailWire }, requestId: 'req-ai' }));

      const result = await firstValueFrom(service.setConversationAiHandling('c1', 'platform_ai'));

      expect(api.post).toHaveBeenCalledWith('tenant/conversations/c1/ai-handling', {
        mode: 'platform_ai',
      });
      expect(result.data).toEqual(conversationDetailFromWire(detailWire));
      expect(result.requestId).toBe('req-ai');
    });
  });

  describe('requestSummary', () => {
    it('posts to summary endpoint and returns summary response', async () => {
      api.post.mockReturnValue(
        of({
          data: {
            summary: 'The customer wants a refund for order #1234.',
            generatedAt: '2026-07-18T10:00:00Z',
            messageCount: 23,
          },
          requestId: 'req-summary',
        }),
      );

      const result = await firstValueFrom(service.requestSummary('c1'));

      expect(api.post).toHaveBeenCalledWith('/tenant/conversations/c1/summary', undefined);
      expect(result.data).toEqual({
        summary: 'The customer wants a refund for order #1234.',
        generatedAt: '2026-07-18T10:00:00Z',
        messageCount: 23,
      });
      expect(result.requestId).toBe('req-summary');
    });
  });

  describe('getFeedbackSummary', () => {
    it('maps the flat feedback summary response', async () => {
      api.get.mockReturnValue(of({ data: { average_rating: 4.5, feedback_count: 8 } }));

      const result = await firstValueFrom(service.getFeedbackSummary());

      expect(result.data).toEqual({ averageRating: 4.5, feedbackCount: 8 });
    });
  });

  it('maps the real tool activity decider object and nullable fields', async () => {
    api.get.mockReturnValue(
      of({
        data: {
          items: [
            {
              id: 'tr1',
              toolName: 'lookup_order',
              toolSource: 'builtin',
              arguments: {},
              status: 'approved',
              approvalRequired: true,
              chainIndex: 0,
              createdAt: '2026-07-18T10:00:00Z',
              expiresAt: null,
              durationMs: null,
              result: null,
              error: null,
              decidedAt: null,
              decidedBy: { membershipId: 'm1', displayName: 'Alice Agent' },
            },
          ],
        },
      }),
    );

    const result = await firstValueFrom(service.getToolActivity('c1'));

    expect(result.data.items[0]).toMatchObject({ decidedByDisplayName: 'Alice Agent' });
    expect(result.data.items[0]?.expiresAt).toBeUndefined();
    expect(result.data.items[0]?.durationMs).toBeUndefined();
  });

  it('maps a tool decision ToolRequestRow without an enriched decider object', async () => {
    api.post.mockReturnValue(
      of({
        data: {
          id: 'tr1',
          tenantId: 't1',
          conversationId: 'c1',
          generationId: 'g1',
          toolName: 'lookup_order',
          toolSource: 'builtin',
          tenantToolId: null,
          arguments: {},
          status: 'approved',
          approvalRequired: true,
          expiresAt: null,
          chainIndex: 0,
          startedAt: null,
          finishedAt: null,
          result: null,
          error: null,
          createdAt: '2026-07-18T10:00:00Z',
          decidedByMembershipId: 'm1',
          decidedAt: '2026-07-18T10:01:00Z',
        },
      }),
    );

    const result = await firstValueFrom(service.decideToolRequest('tr1', 'approve'));

    expect(result.data.id).toBe('tr1');
    expect(result.data.decidedByDisplayName).toBeUndefined();
  });

  describe('setConversationAiHandling', () => {
    it('maps the human response envelope and preserves the returned escalation', async () => {
      api.post.mockReturnValue(
        of({
          data: {
            data: {
              conversation: {
                id: 'c1',
                version: 2,
                customer: { id: 'cu1', display_name: 'Maya Chen' },
                channel: 'web_chat',
                status: 'open',
                participants: [],
                legal_hold: false,
                awaiting_ai_decision: false,
              },
              escalation: {
                id: 'e1',
                conversationId: 'c1',
                reason: 'human requested',
                requiredSkills: [{ id: null, name: 'Billing' }],
                status: 'queued',
                routing: null,
                escalatedAt: '2026-07-18T10:00:00Z',
                closedAt: null,
              },
            },
          },
        }),
      );

      const result = await firstValueFrom(service.setConversationAiHandling('c1', 'human'));

      expect(result.data.id).toBe('c1');
      expect('escalation' in result.data).toBe(true);
      if (!('escalation' in result.data)) throw new Error('human response omitted escalation');
      expect(result.data.escalation).toEqual({
        id: 'e1',
        conversationId: 'c1',
        reason: 'human requested',
        requiredSkills: [{ id: null, name: 'Billing' }],
        status: 'queued',
        routing: null,
        escalatedAt: '2026-07-18T10:00:00Z',
        closedAt: null,
      });
    });

    it('omits escalation from the platform AI response', async () => {
      api.post.mockReturnValue(
        of({
          data: {
            data: {
              id: 'c1',
              version: 1,
              customer: { id: 'cu1', display_name: 'Maya Chen' },
              channel: 'web_chat',
              status: 'open',
              participants: [],
              awaiting_ai_decision: false,
              legal_hold: false,
            },
          },
        }),
      );

      const result = await firstValueFrom(service.setConversationAiHandling('c1', 'platform_ai'));

      expect('escalation' in result.data).toBe(false);
    });
  });

  describe('create', () => {
    it('sends create payload and maps response', async () => {
      const payload: CreateConversationPayload = {
        customerId: 'cu1',
        channel: 'web_chat',
        message: { body: 'I need help' },
      };
      const detailWire: ConversationDetailWire = {
        id: 'c-new',
        version: 1,
        customer: { id: 'cu1', display_name: 'Maya Chen' },
        channel: 'web_chat',
        status: 'open',
        assignee: null,
        last_message: null,
        last_activity_at: '2026-07-13T12:00:00Z',
        created_at: '2026-07-13T12:00:00Z',
        awaiting_ai_decision: false,
        participants: [],
        legal_hold: false,
        legal_hold_since: null,
      };
      api.post.mockReturnValue(of({ data: { data: detailWire }, requestId: 'req-create' }));

      const result = await firstValueFrom(service.create(payload));

      expect(api.post).toHaveBeenCalledWith('/tenant/conversations', {
        customer_id: 'cu1',
        channel: 'web_chat',
        message: { body: 'I need help' },
      });
      expect(result.data).toEqual(conversationDetailFromWire(detailWire));
      expect(result.requestId).toBe('req-create');
    });
  });
});
