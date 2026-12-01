import { inject } from '@angular/core';
import { patchState, signalStore, withMethods, withState } from '@ngrx/signals';
import { rxMethod } from '@ngrx/signals/rxjs-interop';
import { catchError, map, of, pipe, switchMap, tap } from 'rxjs';
import { ApiError } from '../../../core/api/api.models';
import { toApiError } from '../../../core/errors/api-error';
import {
  AiCostsApiService,
  AiCostReport,
  CreateModelPrice,
  ModelPrice,
} from './ai-costs-api.service';

interface AiCostsState {
  readonly prices: readonly ModelPrice[];
  readonly pricesLoading: boolean;
  readonly pricesLoaded: boolean;
  readonly pricesError: ApiError | null;
  readonly createdPrice: ModelPrice | null;
  readonly report: AiCostReport | null;
  readonly from: string;
  readonly to: string;
  readonly grouping: 'day' | 'month';
  readonly loading: boolean;
  readonly saving: boolean;
  readonly error: ApiError | null;
  readonly saveError: ApiError | null;
}

export const AiCostsStore = signalStore(
  withState<AiCostsState>(() => {
    const today = new Date().toISOString().slice(0, 10);
    const thirtyDaysAgoDate = new Date(`${today}T00:00:00.000Z`);
    thirtyDaysAgoDate.setUTCDate(thirtyDaysAgoDate.getUTCDate() - 29);
    return {
      prices: [],
      pricesLoading: false,
      pricesLoaded: false,
      pricesError: null,
      createdPrice: null,
      report: null,
      from: thirtyDaysAgoDate.toISOString().slice(0, 10),
      to: today,
      grouping: 'day',
      loading: false,
      saving: false,
      error: null,
      saveError: null,
    };
  }),
  withMethods((store, api = inject(AiCostsApiService)) => {
    const loadPrices = rxMethod<void>(
      pipe(
        tap(() =>
          patchState(store, { pricesLoading: true, pricesLoaded: false, pricesError: null }),
        ),
        switchMap(() =>
          api.listPrices().pipe(
            map(({ data }) => data.data),
            catchError((err: unknown) => {
              patchState(store, {
                pricesLoading: false,
                pricesError: toApiError(err),
              });
              return of(null);
            }),
          ),
        ),
        tap((prices) => {
          if (prices) patchState(store, { prices, pricesLoading: false, pricesLoaded: true });
        }),
      ),
    );
    const loadReport = rxMethod<{ from: string; to: string; grouping: 'day' | 'month' }>(
      pipe(
        tap(({ from, to, grouping }) =>
          patchState(store, { from, to, grouping, loading: true, error: null, report: null }),
        ),
        switchMap(({ from, to, grouping }) =>
          api.getReport(from, to, grouping).pipe(
            map(({ data }) => data),
            catchError((err: unknown) => {
              patchState(store, { loading: false, error: toApiError(err) });
              return of(null);
            }),
          ),
        ),
        tap((report) => {
          if (report) patchState(store, { report, loading: false });
        }),
      ),
    );
    const create = rxMethod<CreateModelPrice>(
      pipe(
        tap(() => patchState(store, { saving: true, saveError: null, createdPrice: null })),
        switchMap((body) =>
          api.createPrice(body).pipe(
            map(({ data }) => data),
            catchError((err: unknown) => {
              patchState(store, { saving: false, saveError: toApiError(err) });
              return of(null);
            }),
          ),
        ),
        tap((price) => {
          if (price) {
            patchState(store, {
              saving: false,
              prices: [price, ...store.prices()],
              createdPrice: price,
            });
            loadPrices();
          }
        }),
      ),
    );
    return {
      load(includeCatalog: boolean): void {
        if (includeCatalog) loadPrices();
        loadReport({ from: store.from(), to: store.to(), grouping: store.grouping() });
      },
      applyRange(from: string, to: string, grouping: 'day' | 'month'): void {
        loadReport({ from, to, grouping });
      },
      createPrice(body: CreateModelPrice): void {
        create(body);
      },
    };
  }),
);
