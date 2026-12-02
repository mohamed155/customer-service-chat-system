import { ApiError } from '../../../core/api/api.models';
import { toApiError } from '../../../core/errors/api-error';
import { inject } from '@angular/core';
import { patchState, signalStore, withHooks, withMethods, withState } from '@ngrx/signals';
import { rxMethod } from '@ngrx/signals/rxjs-interop';
import { pipe, switchMap, tap } from 'rxjs';
import { catchError, map, of } from 'rxjs';
import { PlatformPlan, PlatformSubscriptionRow } from '../../../core/api/tenant-api.models';
import { CreatePlanRequest, PlatformBillingApiService } from './platform-billing-api.service';
import type { ProviderIssue } from './platform-billing-api.service';

export interface PlatformBillingState {
  readonly plans: PlatformPlan[];
  readonly subscriptions: PlatformSubscriptionRow[];
  readonly issues: ProviderIssue[];
  readonly nextIssueCursor: string | null;
  readonly loading: boolean;
  readonly issuesLoading: boolean;
  readonly error: ApiError | null;
  readonly issuesError: ApiError | null;
  readonly saving: boolean;
}

export const PlatformBillingStore = signalStore(
  withState<PlatformBillingState>({
    plans: [],
    subscriptions: [],
    issues: [],
    nextIssueCursor: null,
    loading: false,
    issuesLoading: false,
    error: null,
    issuesError: null,
    saving: false,
  }),
  withMethods((store, api = inject(PlatformBillingApiService)) => {
    let issuesGeneration = 0;
    const loadAll = rxMethod<void>(
      pipe(
        tap(() => patchState(store, { loading: true, error: null })),
        switchMap(() =>
          api.getPlans().pipe(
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
        switchMap((plans) => {
          if (!plans) return of(null);
          patchState(store, { plans });
          return api.getSubscriptions().pipe(
            map(({ data }) => data),
            catchError((err: unknown) => {
              patchState(store, {
                loading: false,
                error: toApiError(err),
              });
              return of(null);
            }),
          );
        }),
        tap((subscriptions) => {
          if (subscriptions) {
            patchState(store, { subscriptions, loading: false });
          }
        }),
      ),
    );

    const createPlan = rxMethod<CreatePlanRequest>(
      pipe(
        tap(() => patchState(store, { saving: true, error: null })),
        switchMap((req) =>
          api.createPlan(req).pipe(
            map(({ data }) => data),
            catchError((err: unknown) => {
              patchState(store, {
                saving: false,
                error: toApiError(err),
              });
              return of(null);
            }),
          ),
        ),
        tap((plan) => {
          if (plan) {
            patchState(store, { plans: [...store.plans(), plan], saving: false });
          }
        }),
      ),
    );

    const retirePlan = rxMethod<string>(
      pipe(
        tap(() => patchState(store, { saving: true, error: null })),
        switchMap((planId) =>
          api.updatePlanStatus(planId, 'retired').pipe(
            map(({ data }) => data),
            catchError((err: unknown) => {
              patchState(store, {
                saving: false,
                error: toApiError(err),
              });
              return of(null);
            }),
          ),
        ),
        tap((updated) => {
          if (updated) {
            patchState(store, {
              plans: store.plans().map((p) => (p.id === updated.id ? updated : p)),
              saving: false,
            });
          }
        }),
      ),
    );

    const activatePlan = rxMethod<string>(
      pipe(
        tap(() => patchState(store, { saving: true, error: null })),
        switchMap((planId) =>
          api.updatePlanStatus(planId, 'active').pipe(
            map(({ data }) => data),
            catchError((err: unknown) => {
              patchState(store, {
                saving: false,
                error: toApiError(err),
              });
              return of(null);
            }),
          ),
        ),
        tap((updated) => {
          if (updated) {
            patchState(store, {
              plans: store.plans().map((p) => (p.id === updated.id ? updated : p)),
              saving: false,
            });
          }
        }),
      ),
    );

    const assignSubscription = rxMethod<{ tenantId: string; planId: string; status: string }>(
      pipe(
        tap(() => patchState(store, { saving: true, error: null })),
        switchMap(({ tenantId, planId, status }) =>
          api.putSubscription(tenantId, { planId, status }).pipe(
            map(() => undefined),
            catchError((err: unknown) => {
              patchState(store, {
                saving: false,
                error: toApiError(err),
              });
              return of(null);
            }),
          ),
        ),
        switchMap(() =>
          api.getSubscriptions().pipe(
            map(({ data }) => data),
            catchError((err: unknown) => {
              patchState(store, {
                saving: false,
                error: toApiError(err),
              });
              return of(null);
            }),
          ),
        ),
        tap((subscriptions) => {
          if (subscriptions) {
            patchState(store, { subscriptions, saving: false });
          }
        }),
      ),
    );

    const loadIssues = rxMethod<void>(
      pipe(
        tap(() => {
          issuesGeneration += 1;
          patchState(store, { issuesError: null, issuesLoading: true, nextIssueCursor: null });
        }),
        switchMap(() =>
          api.getIssues().pipe(
            map(({ data }) => data),
            catchError((err: unknown) => {
              patchState(store, { issuesError: toApiError(err), issuesLoading: false });
              return of(null);
            }),
          ),
        ),
        tap((page) => {
          if (page) {
            patchState(store, {
              issues: page.items,
              nextIssueCursor: page.next_cursor,
              issuesError: null,
              issuesLoading: false,
            });
          }
        }),
      ),
    );

    const loadMoreIssues = rxMethod<void>(
      pipe(
        tap(() => patchState(store, { issuesError: null })),
        switchMap(() => {
          const cursor = store.nextIssueCursor();
          const generation = issuesGeneration;
          return cursor
            ? api.getIssues(cursor).pipe(
                map(({ data }) => ({ page: data, generation })),
                catchError((err: unknown) => {
                  if (generation === issuesGeneration) {
                    patchState(store, { issuesError: toApiError(err) });
                  }
                  return of(null);
                }),
              )
            : of(null);
        }),
        tap((result) => {
          if (result && result.generation === issuesGeneration)
            patchState(store, {
              issues: [...store.issues(), ...result.page.items],
              nextIssueCursor: result.page.next_cursor,
            });
        }),
      ),
    );

    const linkProviderPrice = rxMethod<{ planId: string; priceId: string }>(
      pipe(
        tap(() => patchState(store, { saving: true, error: null })),
        switchMap(({ planId, priceId }) =>
          api.linkProviderPrice(planId, priceId).pipe(
            map(({ data }) => data),
            catchError((err: unknown) => {
              patchState(store, { saving: false, error: toApiError(err) });
              return of(null);
            }),
          ),
        ),
        tap((updated) => {
          if (updated)
            patchState(store, {
              plans: store.plans().map((plan) => (plan.id === updated.id ? updated : plan)),
              saving: false,
            });
        }),
      ),
    );

    const retryIssue = rxMethod<string>(
      pipe(
        tap(() => patchState(store, { saving: true, error: null })),
        switchMap((id) =>
          api.retryIssue(id).pipe(
            map(() => id),
            catchError((err: unknown) => {
              patchState(store, { saving: false, error: toApiError(err) });
              return of(null);
            }),
          ),
        ),
        tap((result) => {
          if (result) {
            patchState(store, {
              saving: false,
              issues: store.issues().filter((issue) => issue.id !== result),
            });
            loadIssues();
          }
        }),
      ),
    );

    return {
      loadAll(): void {
        loadAll();
      },
      createPlan(req: CreatePlanRequest): void {
        createPlan(req);
      },
      retirePlan(planId: string): void {
        retirePlan(planId);
      },
      activatePlan(planId: string): void {
        activatePlan(planId);
      },
      assignSubscription(tenantId: string, planId: string, status: string): void {
        assignSubscription({ tenantId, planId, status });
      },
      loadIssues(): void {
        loadIssues();
      },
      loadMoreIssues(): void {
        loadMoreIssues();
      },
      linkProviderPrice(planId: string, priceId: string): void {
        linkProviderPrice({ planId, priceId });
      },
      retryIssue(id: string): void {
        retryIssue(id);
      },
    };
  }),
  withHooks((store) => ({
    onInit(): void {
      store.loadAll();
      store.loadIssues();
    },
  })),
);
