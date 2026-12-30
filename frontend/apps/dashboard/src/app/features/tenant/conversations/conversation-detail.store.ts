import { computed, inject } from '@angular/core';
import {
  patchState,
  signalStore,
  withComputed,
  withHooks,
  withMethods,
  withState,
} from '@ngrx/signals';
import { rxMethod } from '@ngrx/signals/rxjs-interop';
import { filter, pipe, switchMap, tap } from 'rxjs';
import { catchError, map, of } from 'rxjs';
import {
  AddMessagePayload,
  AiMessageCompleted,
  AiMessageDelta,
  AiMessageStarted,
  ConversationDetailEscalation,
  ConversationStatus,
  Message,
  MessageDelivery,
  ToolRequest,
  ToolRequestUpdatedEvent,
  conversationDetailFromWire,
} from '../../../core/api/tenant-api.models';
import { RealtimeService, SseEvent } from '../../../core/realtime/realtime.service';
import { ConversationsApiService } from './conversations-api.service';
import { withTenantScope } from '../../../core/state/tenant-scope';
import { ApiError } from '../../../core/api/api.models';
import { toApiError } from '../../../core/errors/api-error';
import type { components } from '../../../core/api/generated/api';
type Schemas = components['schemas'];

export type GenerationPhase = 'idle' | 'thinking' | 'streaming';

export interface ActiveGeneration {
  readonly generationId: string;
  readonly phase: GenerationPhase;
  readonly buffer: string;
}

export interface TimelinePage {
  readonly items: Message[];
  readonly cursor: string | null;
  readonly hasMore: boolean;
}

interface ConversationDetailState {
  readonly conversation: ConversationDetailEscalation | null;
  readonly timelinePages: TimelinePage[];
  readonly loading: boolean;
  readonly loadingTimeline: boolean;
  readonly submitting: boolean;
  /** What went wrong, kept whole: the page shows the text for its code and its request reference. */
  readonly error: ApiError | null;
  readonly conflictReason:
    | 'status'
    | 'assignee'
    | 'activity'
    | 'status_assignee'
    | 'status_activity'
    | 'assignee_activity'
    | 'multiple'
    | null;
  readonly timelineError: ApiError | null;
  readonly activeGeneration: ActiveGeneration | null;
  readonly openConversationId: string | null;
  readonly toolActivity: Record<string, ToolRequest>;
}

const initialState: ConversationDetailState = {
  conversation: null,
  timelinePages: [],
  loading: false,
  loadingTimeline: false,
  submitting: false,
  error: null,
  conflictReason: null,
  timelineError: null,
  activeGeneration: null,
  openConversationId: null,
  toolActivity: {},
};

export const ConversationDetailStore = signalStore(
  withState<ConversationDetailState>(initialState),
  withComputed(({ timelinePages }) => ({
    timeline: computed(() =>
      [...timelinePages()]
        .reverse()
        .flatMap((page) => page.items)
        .sort((a, b) => new Date(a.createdAt).getTime() - new Date(b.createdAt).getTime()),
    ),
    hasMoreTimeline: computed(() => {
      const pages = timelinePages();
      return pages.length === 0 || pages[pages.length - 1]?.hasMore === true;
    }),
    oldestCursor: computed(() => {
      const pages = timelinePages();
      return pages.length > 0 ? (pages[pages.length - 1]?.cursor ?? null) : null;
    }),
  })),
  withMethods((store, api = inject(ConversationsApiService)) => {
    const loadDetail = rxMethod<string>(
      pipe(
        tap(() => patchState(store, { loading: true, error: null, conflictReason: null })),
        switchMap((id) =>
          api.get(id).pipe(
            map(({ data }) => data),
            catchError((err: unknown) => {
              patchState(store, {
                loading: false,
                error: toApiError(err),
              });
              return of(null);
            }),
          ),
        ),
        tap((conversation) => {
          if (conversation) {
            patchState(store, {
              conversation,
              loading: false,
            });
          }
        }),
      ),
    );

    const loadTimeline = rxMethod<string>(
      pipe(
        tap(() => patchState(store, { loadingTimeline: true, timelineError: null })),
        switchMap((id) => {
          const messagesAtRequest = new Set(
            store.timelinePages().flatMap((page) => page.items.map((message) => message.id)),
          );
          return api.getTimeline(id).pipe(
            map(({ data }) => ({ data, messagesAtRequest })),
            catchError((err: unknown) => {
              patchState(store, {
                loadingTimeline: false,
                timelineError: toApiError(err),
              });
              return of(null);
            }),
          );
        }),
        tap((response) => {
          if (response) {
            const { data: result, messagesAtRequest } = response;
            const messagesAddedDuringRequest = store
              .timelinePages()
              .flatMap((page) => page.items)
              .filter((message) => !messagesAtRequest.has(message.id));
            const items = mergeMessagesById(result.items, messagesAddedDuringRequest);
            patchState(store, {
              timelinePages: [{ items, cursor: result.nextCursor, hasMore: result.hasMore }],
              loadingTimeline: false,
            });
          }
        }),
      ),
    );

    const loadToolActivity = rxMethod<string>(
      pipe(
        switchMap((id) =>
          api.getToolActivity(id).pipe(
            map(({ data }) => data),
            catchError(() => of({ items: [] as ToolRequest[] })),
          ),
        ),
        tap((result) => {
          const map: Record<string, ToolRequest> = {};
          for (const item of result?.items ?? []) {
            map[item.id] = item;
          }
          patchState(store, { toolActivity: map });
        }),
      ),
    );

    const loadOlderRx = rxMethod<{ id: string; cursor: string }>(
      pipe(
        tap(() => patchState(store, { loadingTimeline: true, timelineError: null })),
        switchMap(({ id, cursor }) =>
          api.getTimeline(id, cursor).pipe(
            map(({ data }) => data),
            catchError((err: unknown) => {
              patchState(store, {
                loadingTimeline: false,
                timelineError: toApiError(err),
              });
              return of(null);
            }),
          ),
        ),
        tap((result) => {
          if (result) {
            patchState(store, {
              timelinePages: [
                ...store.timelinePages(),
                { items: result.items, cursor: result.nextCursor, hasMore: result.hasMore },
              ],
              loadingTimeline: false,
            });
          }
        }),
      ),
    );

    return {
      load(id: string): void {
        loadDetail(id);
        loadTimeline(id);
        loadToolActivity(id);
      },
      loadOlder(id: string): void {
        const cursor = store.oldestCursor();
        if (cursor) loadOlderRx({ id, cursor });
      },
      addMessage(conversationId: string, message: AddMessagePayload): void {
        const convId = conversationId;
        const isNote = message.kind === 'note';
        patchState(store, { submitting: true });
        api.addMessage(convId, message).subscribe({
          next: (response) => {
            const { message: newMessage, conversation: convState } = response.data;
            patchState(store, {
              timelinePages: [
                ...store.timelinePages(),
                { items: [newMessage], cursor: null, hasMore: false },
              ],
              submitting: false,
            });
            const current = store.conversation();
            if (current) {
              patchState(store, {
                conversation: {
                  ...current,
                  version: convState.version,
                  ...(isNote
                    ? {}
                    : { status: convState.status, lastActivityAt: convState.lastActivityAt }),
                },
              });
            }
          },
          error: (err: unknown) => {
            patchState(store, {
              submitting: false,
              error: toApiError(err),
            });
          },
        });
      },
      patchStatus(id: string, status: ConversationStatus): void {
        const previous = store.conversation();
        if (!previous) return;
        patchState(store, { conflictReason: null });
        api.patch(id, { status, version: previous.version }).subscribe({
          next: (response) => {
            const current = store.conversation();
            patchState(store, {
              conversation: current
                ? { ...response.data, escalation: current.escalation }
                : (response.data as ConversationDetailEscalation),
              error: null,
              conflictReason: null,
            });
          },
          error: (err: unknown) => {
            applyPatchError(err, previous, id);
          },
        });
      },
      setConversationId(id: string | null): void {
        patchState(store, { openConversationId: id });
        if (id) {
          loadDetail(id);
          loadTimeline(id);
          loadToolActivity(id);
        } else {
          patchState(store, { activeGeneration: null, toolActivity: {} });
        }
      },

      openConversation(id: string): void {
        const prev = store.openConversationId();
        if (prev !== id) {
          patchState(store, { openConversationId: id, activeGeneration: null });
          loadDetail(id);
          loadTimeline(id);
          loadToolActivity(id);
        }
      },

      reloadConversation(id: string): void {
        if (store.openConversationId() === id) {
          loadDetail(id);
        }
      },

      handleAiEvent(event: SseEvent): void {
        const convId = store.openConversationId();
        if (!convId) return;

        const parsed = tryParseJson(event.data);
        if (!parsed) return;
        const data = parsed as { conversationId?: string };
        if (!data.conversationId || data.conversationId !== convId) return;

        switch (event.event) {
          case 'ai.message.started': {
            const payload = data as unknown as AiMessageStarted;
            patchState(store, {
              activeGeneration: {
                generationId: payload.generationId,
                phase: 'thinking',
                buffer: '',
              },
            });
            break;
          }
          case 'ai.message.delta': {
            const payload = data as unknown as AiMessageDelta;
            const current = store.activeGeneration();
            if (current?.generationId === payload.generationId) {
              patchState(store, {
                activeGeneration: {
                  ...current,
                  phase: 'streaming',
                  buffer: current.buffer + payload.text,
                },
              });
            }
            break;
          }
          case 'ai.message.completed': {
            const payload = data as unknown as AiMessageCompleted;
            const current = store.activeGeneration();
            if (current?.generationId === payload.generationId) {
              patchState(store, {
                timelinePages: [
                  ...store.timelinePages(),
                  { items: [payload.message], cursor: null, hasMore: false },
                ],
                activeGeneration: null,
              });
            }
            break;
          }
          case 'ai.message.superseded':
          case 'ai.message.failed': {
            patchState(store, { activeGeneration: null });
            break;
          }
        }
      },

      handleToolEvent(event: SseEvent): void {
        const convId = store.openConversationId();
        if (!convId) return;

        const parsed = tryParseJson(event.data);
        if (!parsed) return;

        const wrapped = parsed as { payload?: Record<string, unknown> };
        const payload = wrapped.payload;
        if (!payload) return;

        const data = payload as { conversationId?: string };
        if (!data.conversationId || data.conversationId !== convId) return;

        switch (event.event) {
          case 'tool.request.created': {
            const entry = payload as unknown as ToolRequest;
            patchState(store, {
              toolActivity: { ...store.toolActivity(), [entry.id]: entry },
            });
            break;
          }
          case 'tool.request.updated': {
            const update = payload as unknown as ToolRequestUpdatedEvent;
            const current = store.toolActivity()[update.id];
            if (current) {
              const merged: ToolRequest = {
                ...current,
                status: update.status,
                durationMs: update.durationMs,
                error: update.error,
              };
              patchState(store, {
                toolActivity: { ...store.toolActivity(), [update.id]: merged },
              });
            }
            break;
          }
        }
      },

      handleMessageStatusEvent(event: SseEvent): void {
        const convId = store.openConversationId();
        if (!convId) return;

        const parsed = tryParseJson(event.data);
        if (!parsed) return;

        const data = parsed as {
          conversationId?: string;
          messageId?: string;
          status?: string;
          failureReason?: string | null;
        };
        if (!data.conversationId || data.conversationId !== convId || !data.messageId) return;

        const pages = store.timelinePages();
        const updated = pages.map((page) => ({
          ...page,
          items: page.items.map((msg) => {
            if (msg.id === data.messageId) {
              return {
                ...msg,
                delivery: {
                  status: (data.status as MessageDelivery['status']) ?? 'failed',
                  failureReason: data.failureReason ?? null,
                } as MessageDelivery,
              };
            }
            return msg;
          }),
        }));
        patchState(store, { timelinePages: updated });
      },

      setAiHandling(conversationId: string, mode: 'platform_ai' | 'human'): void {
        api.setConversationAiHandling(conversationId, mode).subscribe({
          next: (response) => {
            const current = store.conversation();
            patchState(store, {
              conversation: current
                ? { ...current, ...response.data }
                : (response.data as ConversationDetailEscalation),
            });
          },
          error: (err: unknown) => {
            patchState(store, {
              error: toApiError(err),
            });
          },
        });
      },

      patchAssignment(id: string, membershipId: string | null): void {
        const previous = store.conversation();
        if (!previous) return;
        patchState(store, { conflictReason: null });
        api.patch(id, { assignedMembershipId: membershipId, version: previous.version }).subscribe({
          next: (response) => {
            const current = store.conversation();
            patchState(store, {
              conversation: current
                ? { ...response.data, escalation: current.escalation }
                : (response.data as ConversationDetailEscalation),
              error: null,
              conflictReason: null,
            });
          },
          error: (err: unknown) => {
            applyPatchError(err, previous, id);
          },
        });
      },
    };

    function applyPatchError(
      err: unknown,
      previous: ConversationDetailEscalation,
      conversationId: string,
    ): void {
      const error = toApiError(err);
      const detail = error.details?.find((item) => 'current' in item);
      const currentWire = (detail as { current?: unknown } | undefined)?.current as
        Schemas['ConversationDetail'] | undefined;
      if (error.code === 'version_conflict' && currentWire) {
        const stored = store.conversation();
        const openId = store.openConversationId();
        if (
          currentWire.id !== conversationId ||
          stored?.id !== conversationId ||
          (openId !== null && openId !== conversationId)
        ) {
          return;
        }
        const current = {
          ...conversationDetailFromWire(currentWire),
          escalation: previous.escalation,
        };
        const changed: Array<'status' | 'assignee' | 'activity'> = [];
        if (previous.status !== current.status) changed.push('status');
        if (previous.assignee?.membershipId !== current.assignee?.membershipId)
          changed.push('assignee');
        if (previous.lastActivityAt !== current.lastActivityAt) changed.push('activity');
        if (current.version < stored.version) {
          patchState(store, { error, conflictReason: 'multiple' });
          return;
        }
        if (current.version === stored.version) return;
        patchState(store, {
          conversation: current,
          error,
          conflictReason:
            changed.length === 3
              ? 'multiple'
              : changed.length === 2
                ? (changed.join('_') as 'status_assignee' | 'status_activity' | 'assignee_activity')
                : (changed[0] ?? 'multiple'),
        });
        if (changed.includes('activity')) loadTimeline(conversationId);
        return;
      }
      patchState(store, { error, conflictReason: null });
    }
  }),
  withHooks({
    onInit(store, _realtime = inject(RealtimeService)) {
      const sub = _realtime
        .events()
        .pipe(
          filter((e) => e.event.startsWith('ai.message.') && store.openConversationId() != null),
        )
        .subscribe((e) => store.handleAiEvent(e));

      const toolSub = _realtime
        .events()
        .pipe(
          filter((e) => e.event.startsWith('tool.request.') && store.openConversationId() != null),
        )
        .subscribe((e) => store.handleToolEvent(e));

      const msgStatusSub = _realtime
        .events()
        .pipe(
          filter(
            (e) => e.event === 'conversation.message_status' && store.openConversationId() != null,
          ),
        )
        .subscribe((e) => store.handleMessageStatusEvent(e));

      (
        store as unknown as {
          realtimeSub: { unsubscribe: () => void };
          toolRealtimeSub: { unsubscribe: () => void };
          msgStatusSub: { unsubscribe: () => void };
        }
      ).realtimeSub = sub;
      (
        store as unknown as {
          realtimeSub: { unsubscribe: () => void };
          toolRealtimeSub: { unsubscribe: () => void };
          msgStatusSub: { unsubscribe: () => void };
        }
      ).toolRealtimeSub = toolSub;
      (
        store as unknown as {
          realtimeSub: { unsubscribe: () => void };
          toolRealtimeSub: { unsubscribe: () => void };
          msgStatusSub: { unsubscribe: () => void };
        }
      ).msgStatusSub = msgStatusSub;
    },
    onDestroy(store) {
      (
        store as unknown as { realtimeSub?: { unsubscribe: () => void } }
      ).realtimeSub?.unsubscribe();
      (
        store as unknown as { toolRealtimeSub?: { unsubscribe: () => void } }
      ).toolRealtimeSub?.unsubscribe();
      (
        store as unknown as { msgStatusSub?: { unsubscribe: () => void } }
      ).msgStatusSub?.unsubscribe();
    },
  }),
  withTenantScope({ initialState }),
);

function mergeMessagesById(refreshed: Message[], addedDuringRequest: Message[]): Message[] {
  const messages = new Map<string, Message>();
  for (const message of addedDuringRequest) messages.set(message.id, message);
  for (const message of refreshed) messages.set(message.id, message);
  return [...messages.values()];
}

function tryParseJson(text: string): Record<string, unknown> | null {
  try {
    return JSON.parse(text) as Record<string, unknown>;
  } catch {
    return null;
  }
}
