import { HttpParams } from '@angular/common/http';
import { inject, Injectable } from '@angular/core';
import { map, Observable } from 'rxjs';
import { ApiResponse, PaginatedResponse } from '../../../core/api/api.models';
import { ApiService } from '../../../core/api/api.service';
import type { components } from '../../../core/api/generated/api';
type Schemas = components['schemas'];
import {
  AddMessagePayload,
  addMessagePayloadToWire,
  Conversation,
  ConversationDetail,
  ConversationDetailEscalation,
  conversationDetailEscalationFromWire,
  conversationDetailFromWire,
  escalationFromWire,
  ConversationListQuery,
  conversationFromWire,
  CreateConversationPayload,
  createConversationPayloadToWire,
  DecideToolRequestRequest,
  FeedbackSummary,
  feedbackSummaryFromWire,
  Message,
  messageFromWire,
  SlaEntry,
  PatchConversationPayload,
  patchPayloadToWire,
  TeamMember,
  teamMemberFromWire,
  ToolRequest,
  toolRequestFromWire,
} from '../../../core/api/tenant-api.models';

interface ToolActivityItemWire {
  readonly id: string;
  readonly toolName: string;
  readonly toolSource: 'builtin' | 'tenant';
  readonly arguments: unknown;
  readonly status: string;
  readonly approvalRequired: boolean;
  readonly chainIndex: number;
  readonly createdAt: string;
  readonly expiresAt: string | null;
  readonly durationMs: number | null;
  readonly result: unknown | null;
  readonly error: string | null;
  readonly decidedAt: string | null;
  readonly decidedBy: { readonly membershipId: string; readonly displayName: string } | null;
}

interface ToolActivityResponseWire {
  readonly items: ToolActivityItemWire[];
}
interface ToolRequestRowWire {
  readonly id: string;
  readonly toolName: string;
  readonly toolSource: string;
  readonly arguments: unknown;
  readonly status: string;
  readonly approvalRequired: boolean;
  readonly chainIndex: number;
  readonly createdAt: string;
  readonly expiresAt: string | null;
  readonly durationMs?: number | null;
  readonly result: unknown | null;
  readonly error: string | null;
  readonly decidedAt: string | null;
  readonly decidedByMembershipId: string | null;
}
interface ConversationSummaryResponseWire {
  readonly summary: string;
  readonly generatedAt: string;
  readonly messageCount: number;
}
type AiHandlingResponseWire =
  | { readonly data: Schemas['ConversationDetail'] }
  | {
      readonly data: {
        readonly conversation: Schemas['ConversationDetail'];
        readonly escalation: Schemas['Escalation'];
      };
    };

@Injectable({ providedIn: 'root' })
export class ConversationsApiService {
  private readonly api = inject(ApiService);

  list(
    query: ConversationListQuery = {},
  ): Observable<ApiResponse<PaginatedResponse<Conversation>>> {
    return this.api
      .get<Schemas['ConversationsListResponse']>('/tenant/conversations', this.buildParams(query))
      .pipe(
        map(({ data, ...response }) => ({
          ...response,
          data: {
            items: data.data.map(conversationFromWire),
            nextCursor: data.pagination.next_cursor ?? null,
            hasMore: data.pagination.has_more,
          },
        })),
      );
  }

  listSla(
    query: {
      readonly conversationIds?: readonly string[];
      readonly cursor?: string;
      readonly limit?: number;
    } = {},
  ): Observable<ApiResponse<PaginatedResponse<SlaEntry>>> {
    let params = new HttpParams();
    if (query.conversationIds?.length)
      params = params.set('conversationIds', query.conversationIds.join(','));
    if (query.cursor) params = params.set('cursor', query.cursor);
    if (query.limit !== undefined) params = params.set('limit', String(query.limit));
    return this.api
      .get<components['schemas']['SlaListResponse']>('/tenant/escalations/sla', params)
      .pipe(
        map(({ data, ...response }) => ({
          ...response,
          data: {
            items: data.data,
            nextCursor: data.pagination.nextCursor ?? null,
            hasMore: data.pagination.hasMore,
          },
        })),
      );
  }

  listAssignableMembers(): Observable<ApiResponse<TeamMember[]>> {
    // The endpoint returns a page ({ items, nextCursor, hasMore }), not a bare array.
    return this.api
      .get<Schemas['Page_TeamMemberWithSkills']>('/tenant/members')
      .pipe(
        map(({ data, ...response }) => ({ ...response, data: data.items.map(teamMemberFromWire) })),
      );
  }

  getFeedbackSummary(): Observable<ApiResponse<FeedbackSummary>> {
    return this.api
      .get<components['schemas']['FeedbackSummaryDto']>('/tenant/feedback/summary')
      .pipe(
        map(({ data, ...response }) => ({
          ...response,
          data: feedbackSummaryFromWire(data),
        })),
      );
  }

  getToolActivity(conversationId: string): Observable<ApiResponse<{ items: ToolRequest[] }>> {
    return this.api
      .get<ToolActivityResponseWire>(`/tenant/conversations/${conversationId}/tool-activity`)
      .pipe(
        map(({ data, ...response }) => ({
          ...response,
          data: { items: data.items.map(toolRequestFromWire) },
        })),
      );
  }

  decideToolRequest(
    id: string,
    decision: 'approve' | 'deny',
  ): Observable<ApiResponse<ToolRequest>> {
    const payload: DecideToolRequestRequest = { decision };
    return this.api
      .post<ToolRequestRowWire>(`/tenant/tool-requests/${id}/decide`, payload)
      .pipe(map(({ data, ...response }) => ({ ...response, data: toolRequestFromWire(data) })));
  }

  get(id: string): Observable<ApiResponse<ConversationDetailEscalation>> {
    return this.api.get<Schemas['ConversationDetailEnvelope']>(`/tenant/conversations/${id}`).pipe(
      map(({ data, ...response }) => ({
        ...response,
        data: conversationDetailEscalationFromWire(data.data),
      })),
    );
  }

  getTimeline(id: string, cursor?: string): Observable<ApiResponse<PaginatedResponse<Message>>> {
    const params = cursor ? new HttpParams().set('cursor', cursor) : undefined;
    return this.api
      .get<Schemas['MessagesListResponse']>(`/tenant/conversations/${id}/messages`, params)
      .pipe(
        map(({ data, ...response }) => ({
          ...response,
          data: {
            items: data.data.map(messageFromWire),
            nextCursor: data.pagination.next_cursor ?? null,
            hasMore: data.pagination.has_more,
          },
        })),
      );
  }

  addMessage(
    conversationId: string,
    payload: AddMessagePayload,
  ): Observable<
    ApiResponse<{
      message: Message;
      conversation: { status: Conversation['status']; lastActivityAt: string; version: number };
    }>
  > {
    const wirePayload = addMessagePayloadToWire(payload);
    return this.api
      .post<Schemas['AddMessageResponseEnvelope']>(
        `/tenant/conversations/${conversationId}/messages`,
        wirePayload,
      )
      .pipe(
        map(({ data, ...response }) => ({
          ...response,
          data: {
            message: messageFromWire(data.data.message),
            conversation: {
              status: data.data.conversation.status,
              lastActivityAt: data.data.conversation.last_activity_at,
              version: data.data.conversation.version,
            },
          },
        })),
      );
  }

  patch(
    id: string,
    payload: PatchConversationPayload,
  ): Observable<ApiResponse<ConversationDetail>> {
    const wirePayload = patchPayloadToWire(payload);
    return this.api
      .patch<Schemas['ConversationDetailResponse']>(`/tenant/conversations/${id}`, wirePayload)
      .pipe(
        map(({ data, ...response }) => ({
          ...response,
          data: conversationDetailFromWire(data.data),
        })),
      );
  }

  setConversationAiHandling(
    conversationId: string,
    mode: 'platform_ai' | 'human',
  ): Observable<ApiResponse<ConversationDetail | ConversationDetailEscalation>> {
    return this.api
      .post<AiHandlingResponseWire>(`tenant/conversations/${conversationId}/ai-handling`, { mode })
      .pipe(
        map(({ data, ...response }) => ({
          ...response,
          data:
            'conversation' in data.data
              ? {
                  ...conversationDetailFromWire(data.data.conversation),
                  escalation: escalationFromWire(data.data.escalation),
                }
              : conversationDetailFromWire(data.data),
        })),
      );
  }

  requestSummary(conversationId: string): Observable<
    ApiResponse<{
      summary: string;
      generatedAt: string;
      messageCount: number;
    }>
  > {
    return this.api
      .post<ConversationSummaryResponseWire>(
        `/tenant/conversations/${conversationId}/summary`,
        undefined,
      )
      .pipe(
        map(({ data, ...response }) => ({
          ...response,
          data: {
            summary: data.summary,
            generatedAt: data.generatedAt,
            messageCount: data.messageCount,
          },
        })),
      );
  }

  create(payload: CreateConversationPayload): Observable<ApiResponse<ConversationDetail>> {
    const wirePayload = createConversationPayloadToWire(payload);
    return this.api
      .post<Schemas['ConversationDetailResponse']>('/tenant/conversations', wirePayload)
      .pipe(
        map(({ data, ...response }) => ({
          ...response,
          data: conversationDetailFromWire(data.data),
        })),
      );
  }

  private buildParams(query: ConversationListQuery): HttpParams {
    let params = new HttpParams();
    for (const [key, value] of Object.entries(query))
      if (value !== undefined && value !== null) params = params.set(key, String(value));
    return params;
  }
}
