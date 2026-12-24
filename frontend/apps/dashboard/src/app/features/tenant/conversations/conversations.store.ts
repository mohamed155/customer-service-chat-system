import { computed, inject } from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import { Store } from '@ngrx/store';
import {
  patchState,
  signalStore,
  withComputed,
  withHooks,
  withMethods,
  withState,
} from '@ngrx/signals';
import { rxMethod } from '@ngrx/signals/rxjs-interop';
import {
  EMPTY,
  catchError,
  distinctUntilChanged,
  expand,
  from,
  interval,
  map,
  mergeMap,
  of,
  pipe,
  switchMap,
  tap,
} from 'rxjs';
import { Conversation, ConversationListQuery, SlaEntry } from '../../../core/api/tenant-api.models';
import { selectActiveTenant } from '../../../core/state/tenant-context.feature';
import { withTenantScope } from '../../../core/state/tenant-scope';
import { ConversationsApiService } from './conversations-api.service';
import { ApiError } from '../../../core/api/api.models';
import { toApiError } from '../../../core/errors/api-error';
import { RealtimeService } from '../../../core/realtime/realtime.service';

export interface InboxFilters {
  readonly status?: ConversationListQuery['status'];
  readonly assignee?: string;
  readonly channel?: string;
  readonly escalated?: string;
}

interface ConversationsState {
  readonly filters: InboxFilters;
  readonly cursor: string | null;
  readonly hasMore: boolean;
  readonly items: Conversation[];
  readonly loading: boolean;
  readonly error: ApiError | null;
  readonly selectedId: string | null;
  readonly averageRating: number | null;
  readonly feedbackCount: number;
  readonly slaByConversation: Readonly<Record<string, SlaEntry>>;
  readonly urgentMode: boolean;
  readonly urgentItems: SlaEntry[];
  readonly urgentCursor: string | null;
  readonly urgentHasMore: boolean;
  readonly urgentLoading: boolean;
  readonly urgentError: ApiError | null;
}

const initialState: ConversationsState = {
  filters: { status: 'open' },
  cursor: null,
  hasMore: false,
  items: [],
  loading: false,
  error: null,
  selectedId: null,
  averageRating: null,
  feedbackCount: 0,
  slaByConversation: {},
  urgentMode: false,
  urgentItems: [],
  urgentCursor: null,
  urgentHasMore: false,
  urgentLoading: false,
  urgentError: null,
};

export const ConversationsStore = signalStore(
  withState<ConversationsState>(initialState),
  withComputed(({ items, selectedId, filters }) => ({
    filteredConversations: computed(() => items()),
    selectedConversation: computed(() => items().find((c) => c.id === selectedId()) ?? null),
    statusFilter: computed(() => filters().status ?? 'all'),
  })),
  withMethods(
    (
      store,
      api = inject(ConversationsApiService),
      globalStore = inject(Store, { optional: true }),
    ) => {
      const activeTenant = globalStore?.selectSignal(selectActiveTenant) ?? (() => null);
      let slaEpoch = 0;
      const slaRequestStamps = new Map<string, number>();
      let nextSlaRequestStamp = 0;

      const fetchSla = rxMethod<{ ids: readonly string[]; epoch: number }>(
        pipe(
          mergeMap(({ ids, epoch }) => {
            const chunks: string[][] = [];
            for (let index = 0; index < ids.length; index += 100) {
              chunks.push(ids.slice(index, index + 100));
            }
            return from(chunks).pipe(
              mergeMap((conversationIds) => {
                const stamps = new Map(
                  conversationIds.map((id) => {
                    const stamp = ++nextSlaRequestStamp;
                    slaRequestStamps.set(id, stamp);
                    return [id, stamp] as const;
                  }),
                );
                let firstPage = true;
                return api.listSla({ conversationIds, limit: 100 }).pipe(
                  expand(({ data }) =>
                    data.hasMore && data.nextCursor
                      ? api.listSla({ conversationIds, cursor: data.nextCursor, limit: 100 })
                      : EMPTY,
                  ),
                  map(({ data }) => ({ requestedIds: conversationIds, entries: data.items })),
                  tap(({ requestedIds, entries }) => {
                    if (epoch !== slaEpoch) return;
                    const next = { ...store.slaByConversation() };
                    if (firstPage) {
                      for (const id of requestedIds) {
                        if (slaRequestStamps.get(id) === stamps.get(id)) delete next[id];
                      }
                    }
                    firstPage = false;
                    for (const entry of entries) {
                      if (
                        slaRequestStamps.get(entry.conversation.id) ===
                        stamps.get(entry.conversation.id)
                      )
                        next[entry.conversation.id] = entry;
                    }
                    patchState(store, { slaByConversation: next });
                  }),
                  catchError(() => EMPTY),
                );
              }),
            );
          }),
        ),
      );

      const load = rxMethod<{
        tenantId: string | null;
        filters: InboxFilters;
        cursor: string | null;
        append: boolean;
      }>(
        pipe(
          tap(({ append }) => {
            if (!append) slaEpoch += 1;
            patchState(store, {
              loading: true,
              error: null,
              ...(append ? {} : { items: [], selectedId: null, slaByConversation: {} }),
            });
          }),
          switchMap(({ tenantId, filters, cursor, append }) => {
            if (!tenantId) return of(null);
            const query: ConversationListQuery = { ...filters, cursor: cursor || undefined };
            return api.list(query).pipe(
              map(({ data }) => data),
              catchError((err: unknown) => {
                patchState(store, { loading: false, error: toApiError(err) });
                return of(null);
              }),
              tap((result) => {
                if (!result) return;
                const items = append ? [...store.items(), ...result.items] : result.items;
                patchState(store, {
                  items,
                  cursor: result.nextCursor,
                  hasMore: result.hasMore,
                  loading: false,
                  selectedId: append ? store.selectedId() : (result.items[0]?.id ?? null),
                });
                fetchSla({ ids: result.items.map((item) => item.id), epoch: slaEpoch });
              }),
            );
          }),
        ),
      );

      const loadUrgent = rxMethod<{ cursor: string | null; append: boolean }>(
        pipe(
          tap(({ append }) =>
            patchState(store, {
              urgentLoading: true,
              urgentError: null,
              ...(append ? {} : { urgentItems: [], urgentCursor: null }),
            }),
          ),
          switchMap(({ cursor, append }) => {
            if (!activeTenant()?.id) return of(null);
            return api.listSla({ cursor: cursor ?? undefined, limit: 100 }).pipe(
              map(({ data }) => data),
              catchError((err: unknown) => {
                patchState(store, { urgentLoading: false, urgentError: toApiError(err) });
                return of(null);
              }),
              tap((result) => {
                if (!result) return;
                patchState(store, {
                  urgentItems: append
                    ? mergeUrgentEntries(store.urgentItems(), result.items)
                    : mergeUrgentEntries([], result.items),
                  urgentCursor: result.nextCursor,
                  urgentHasMore: result.hasMore,
                  urgentLoading: false,
                });
              }),
            );
          }),
        ),
      );

      const loadFeedbackSummary = rxMethod<string | null>(
        pipe(
          tap(() => patchState(store, { averageRating: null, feedbackCount: 0 })),
          switchMap((tenantId) => {
            if (!tenantId) return of(null);
            return api.getFeedbackSummary().pipe(
              map(({ data }) => data),
              catchError(() => of(null)),
            );
          }),
          tap((result) => {
            if (result)
              patchState(store, {
                averageRating: result.averageRating,
                feedbackCount: result.feedbackCount,
              });
          }),
        ),
      );

      return {
        loadInbox(): void {
          load({
            tenantId: activeTenant()?.id ?? null,
            filters: store.filters(),
            cursor: null,
            append: false,
          });
        },
        setFilter(filter: Partial<InboxFilters>): void {
          const merged = { ...store.filters(), ...filter };
          patchState(store, { filters: merged, cursor: null });
          load({
            tenantId: activeTenant()?.id ?? null,
            filters: merged,
            cursor: null,
            append: false,
          });
        },
        nextPage(): void {
          if (store.hasMore())
            load({
              tenantId: activeTenant()?.id ?? null,
              filters: store.filters(),
              cursor: store.cursor(),
              append: true,
            });
        },
        resetFilters(): void {
          const defaults: InboxFilters = { status: 'open' };
          patchState(store, { filters: defaults, cursor: null });
          load({
            tenantId: activeTenant()?.id ?? null,
            filters: defaults,
            cursor: null,
            append: false,
          });
        },
        select(id: string): void {
          patchState(store, { selectedId: id });
        },
        setUrgentMode(enabled: boolean): void {
          patchState(store, { urgentMode: enabled, urgentError: null });
          if (enabled) loadUrgent({ cursor: null, append: false });
        },
        loadUrgentMore(): void {
          if (store.urgentHasMore() && store.urgentCursor())
            loadUrgent({ cursor: store.urgentCursor(), append: true });
        },
        refreshSla(): void {
          fetchSla({ ids: store.items().map((item) => item.id), epoch: slaEpoch });
          if (store.urgentMode()) loadUrgent({ cursor: null, append: false });
        },
        invalidateSlaRequests(): void {
          slaEpoch += 1;
        },
        loadFeedbackSummary(): void {
          loadFeedbackSummary(activeTenant()?.id ?? null);
        },
      };
    },
  ),
  withHooks({
    onInit(
      store,
      realtime = inject(RealtimeService),
      globalStore = inject(Store, { optional: true }),
    ) {
      realtime
        .events()
        .pipe(takeUntilDestroyed())
        .subscribe((event) => {
          if (event.event === 'sla.breached') store.refreshSla();
        });
      if (globalStore) {
        globalStore
          .select(selectActiveTenant)
          .pipe(
            map((tenant) => tenant?.id ?? null),
            distinctUntilChanged(),
            switchMap((tenantId) =>
              tenantId ? interval(60_000).pipe(tap(() => store.refreshSla())) : EMPTY,
            ),
            takeUntilDestroyed(),
          )
          .subscribe();
      }
    },
  }),
  withTenantScope({
    initialState,
    loadOnInit: true,
    cancel: (store) => store.invalidateSlaRequests(),
    reload: (store) => {
      store.loadInbox();
      store.loadFeedbackSummary();
    },
  }),
);

function mergeUrgentEntries(
  existing: readonly SlaEntry[],
  incoming: readonly SlaEntry[],
): SlaEntry[] {
  const entries = new Map(existing.map((entry) => [entry.escalationId, entry]));
  for (const entry of incoming) entries.set(entry.escalationId, entry);
  return [...entries.values()];
}
