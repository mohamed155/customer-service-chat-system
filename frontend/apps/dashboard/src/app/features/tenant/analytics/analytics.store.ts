import { inject } from '@angular/core';
import { patchState, signalStore, withMethods, withState } from '@ngrx/signals';
import { rxMethod } from '@ngrx/signals/rxjs-interop';
import { pipe, switchMap, tap } from 'rxjs';
import { catchError, map, of } from 'rxjs';
import { ApiError } from '../../../core/api/api.models';
import { toApiError } from '../../../core/errors/api-error';
import {
  AnalyticsSummary,
  AnalyticsTimeseries,
  SlaBreachAnalytics,
} from '../../../core/api/tenant-api.models';
import { AnalyticsApiService } from '../../../core/api/analytics-api.service';
import { withTenantScope } from '../../../core/state/tenant-scope';
import type { operations } from '../../../core/api/generated/api';

type AnalyticsQuery = NonNullable<operations['get_analytics_summary']['parameters']['query']>;
type AnalyticsRangeRequest = Pick<AnalyticsQuery, 'from' | 'to'> & { channel: string | null };

export interface AnalyticsState {
  readonly from: string;
  readonly to: string;
  readonly preset: '7' | '30' | '90' | 'custom';
  readonly channel: string | null;
  readonly summary: AnalyticsSummary | null;
  readonly timeseries: AnalyticsTimeseries | null;
  readonly slaBreachAnalytics: SlaBreachAnalytics | null;
  readonly slaBreachLoading: boolean;
  readonly slaBreachError: ApiError | null;
  readonly loading: boolean;
  readonly error: ApiError | null;
  /** The selected range is incomplete or ends before it starts. */
  readonly rangeInvalid: boolean;
  readonly rangeIncomplete: boolean;
}

function formatDate(d: Date): string {
  const y = d.getFullYear();
  const m = String(d.getMonth() + 1).padStart(2, '0');
  const day = String(d.getDate()).padStart(2, '0');
  return `${y}-${m}-${day}`;
}

function initialFrom(): string {
  const d = new Date();
  d.setDate(d.getDate() - 29);
  return formatDate(d);
}

function initialTo(): string {
  return formatDate(new Date());
}

const initialState = (): AnalyticsState => ({
  from: initialFrom(),
  to: initialTo(),
  preset: '30',
  channel: null,
  summary: null,
  timeseries: null,
  slaBreachAnalytics: null,
  slaBreachLoading: false,
  slaBreachError: null,
  loading: false,
  error: null,
  rangeInvalid: false,
  rangeIncomplete: false,
});

export const AnalyticsStore = signalStore(
  withState<AnalyticsState>(initialState()),
  withMethods((store, api = inject(AnalyticsApiService)) => {
    const loadSummary = rxMethod<AnalyticsRangeRequest>(
      pipe(
        tap(() => patchState(store, { loading: true, error: null, summary: null })),
        switchMap(({ from, to, channel }) =>
          api
            .getSummary({
              from,
              to,
              channel,
            })
            .pipe(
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
        tap((summary) => {
          if (summary) {
            patchState(store, { summary, loading: false });
          }
        }),
      ),
    );

    const loadTimeseries = rxMethod<AnalyticsRangeRequest>(
      pipe(
        tap(() => patchState(store, { loading: true })),
        switchMap(({ from, to, channel }) =>
          api
            .getTimeseries({
              from,
              to,
              channel,
            })
            .pipe(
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
        tap((timeseries) => {
          if (timeseries) {
            patchState(store, { timeseries, loading: false });
          }
        }),
      ),
    );

    const loadSlaBreachAnalytics = rxMethod<{ from: string; to: string }>(
      pipe(
        tap(() => patchState(store, { slaBreachLoading: true, slaBreachError: null })),
        switchMap(({ from, to }) =>
          api.getSlaBreachAnalytics({ from, to }).pipe(
            map(({ data }) => data),
            catchError((err: unknown) => {
              patchState(store, {
                slaBreachAnalytics: null,
                slaBreachLoading: false,
                slaBreachError: toApiError(err),
              });
              return of(null);
            }),
          ),
        ),
        tap((slaBreachAnalytics) => {
          if (slaBreachAnalytics) {
            patchState(store, { slaBreachAnalytics, slaBreachLoading: false });
          }
        }),
      ),
    );

    return {
      load(): void {
        loadSummary({ from: store.from(), to: store.to(), channel: store.channel() });
        loadTimeseries({ from: store.from(), to: store.to(), channel: store.channel() });
        loadSlaBreachAnalytics({ from: store.from(), to: store.to() });
      },
      retrySlaBreachAnalytics(): void {
        loadSlaBreachAnalytics({ from: store.from(), to: store.to() });
      },
      setPreset(days: '7' | '30' | '90' | 'custom'): void {
        if (days === 'custom') {
          patchState(store, { preset: days });
          return;
        }
        const n = parseInt(days, 10);
        const to = new Date();
        const from = new Date();
        from.setDate(from.getDate() - (n - 1));
        patchState(store, {
          preset: days,
          from: formatDate(from),
          to: formatDate(to),
          rangeInvalid: false,
          rangeIncomplete: false,
        });
        loadSummary({ from: store.from(), to: store.to(), channel: store.channel() });
        loadTimeseries({ from: store.from(), to: store.to(), channel: store.channel() });
        loadSlaBreachAnalytics({ from: store.from(), to: store.to() });
      },
      setCustomRange(from: string | null | undefined, to: string | null | undefined): void {
        if (!from?.trim() || !to?.trim()) {
          patchState(store, { preset: 'custom', rangeInvalid: true, rangeIncomplete: true });
          return;
        }
        if (from > to) {
          patchState(store, { preset: 'custom', rangeInvalid: true, rangeIncomplete: false });
          return;
        }
        patchState(store, {
          from,
          to,
          preset: 'custom',
          rangeInvalid: false,
          rangeIncomplete: false,
        });
        loadSummary({ from: store.from(), to: store.to(), channel: store.channel() });
        loadTimeseries({ from: store.from(), to: store.to(), channel: store.channel() });
        loadSlaBreachAnalytics({ from: store.from(), to: store.to() });
      },
      setChannel(value: string): void {
        patchState(store, { channel: value === 'all' ? null : value });
        loadSummary({ from: store.from(), to: store.to(), channel: store.channel() });
        loadTimeseries({ from: store.from(), to: store.to(), channel: store.channel() });
        loadSlaBreachAnalytics({ from: store.from(), to: store.to() });
      },
    };
  }),
  withTenantScope({
    initialState,
    loadOnInit: true,
    reload: (store) => store.load(),
  }),
);
