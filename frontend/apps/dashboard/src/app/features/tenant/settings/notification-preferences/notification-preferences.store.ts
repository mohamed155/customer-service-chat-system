import { inject } from '@angular/core';
import { patchState, signalStore, withHooks, withMethods, withState } from '@ngrx/signals';
import { rxMethod } from '@ngrx/signals/rxjs-interop';
import { catchError, EMPTY, exhaustMap, map, Observable, of, pipe, switchMap, tap } from 'rxjs';
import { PermissionsService } from '../../../../core/authz/permissions.service';
import {
  NotificationPreference,
  NotificationPreferenceChange,
  NotificationPreferencesResponse,
  NotificationDefaultsResponse,
  NotificationPreferencesApiService,
} from '../../../../core/api/notification-preferences-api.service';
import { ApiError, ApiResponse } from '../../../../core/api/api.models';
import { toApiError } from '../../../../core/errors/api-error';
import { withTenantScope } from '../../../../core/state/tenant-scope';

export const NOTIFICATION_KINDS = [
  'escalation.new',
  'conversation.assigned',
  'ai.response_failed',
  'tool.approval_required',
] as const;
export type NotificationKind = (typeof NOTIFICATION_KINDS)[number];
export type DeliveryMode = 'immediate' | 'digest';
export type PreferenceSource = 'member' | 'tenant' | 'platform';
export interface PreferenceRow {
  readonly kind: NotificationKind;
  readonly enabled: boolean;
  readonly mode: DeliveryMode;
  readonly source: PreferenceSource;
}
type LoadStatus = 'pending' | 'loading' | 'success' | 'error';
type SaveStatus = 'idle' | 'saving' | 'success' | 'error';

interface NotificationPreferencesState {
  preferences: PreferenceRow[];
  originalPreferences: PreferenceRow[];
  suppressed: boolean;
  loading: LoadStatus;
  loadError: ApiError | null;
  saving: SaveStatus;
  saveError: ApiError | null;
  defaults: PreferenceRow[];
  originalDefaults: PreferenceRow[];
  defaultsLoading: LoadStatus;
  defaultsError: ApiError | null;
  defaultsSaving: SaveStatus;
  defaultsSaveError: ApiError | null;
  reenableLoading: boolean;
}

const EMPTY_ROWS = NOTIFICATION_KINDS.map((kind) => ({
  kind,
  enabled: false,
  mode: 'immediate' as const,
  source: 'platform' as const,
}));
const initialState: NotificationPreferencesState = {
  preferences: EMPTY_ROWS,
  originalPreferences: EMPTY_ROWS,
  suppressed: false,
  loading: 'pending',
  loadError: null,
  saving: 'idle',
  saveError: null,
  defaults: EMPTY_ROWS,
  originalDefaults: EMPTY_ROWS,
  defaultsLoading: 'pending',
  defaultsError: null,
  defaultsSaving: 'idle',
  defaultsSaveError: null,
  reenableLoading: false,
};

function rowsFromWire(preferences: NotificationPreference[]): PreferenceRow[] {
  const byKind = new Map(preferences.map((row) => [row.kind, row]));
  return NOTIFICATION_KINDS.map((kind) => {
    const row = byKind.get(kind);
    return {
      kind,
      enabled: row?.enabled ?? false,
      mode: row?.mode === 'digest' ? 'digest' : 'immediate',
      source: row?.source === 'member' || row?.source === 'tenant' ? row.source : 'platform',
    };
  });
}

function changedRows(
  current: PreferenceRow[],
  original: PreferenceRow[],
): NotificationPreferenceChange[] {
  const old = new Map(original.map((row) => [row.kind, row]));
  return current
    .filter((row) => {
      const before = old.get(row.kind);
      return before?.enabled !== row.enabled || before?.mode !== row.mode;
    })
    .map(({ kind, enabled, mode }) => ({ kind, enabled, mode }));
}

export const NotificationPreferencesStore = signalStore(
  withState(initialState),
  withMethods(
    (
      store,
      api = inject(NotificationPreferencesApiService),
      permissions = inject(PermissionsService),
    ) => {
      const load = rxMethod<void>(
        pipe(
          switchMap(() => {
            const canManageDefaults = permissions.has('settings.manage');
            patchState(store, {
              loading: 'loading' as const,
              loadError: null,
              ...(canManageDefaults
                ? { defaultsLoading: 'loading' as const, defaultsError: null }
                : {
                    defaults: EMPTY_ROWS,
                    originalDefaults: EMPTY_ROWS,
                    defaultsLoading: 'pending' as const,
                  }),
            });
            const requests: Observable<{
              member: ApiResponse<NotificationPreferencesResponse>;
              defaults: ApiResponse<NotificationDefaultsResponse> | null;
            }> = api
              .getPreferences()
              .pipe(
                switchMap((member) =>
                  canManageDefaults
                    ? api.getDefaults().pipe(map((defaults) => ({ member, defaults })))
                    : of({ member, defaults: null }),
                ),
              );
            return requests.pipe(
              tap({
                next: (response) => {
                  const preferences = rowsFromWire(response.member.data.data.preferences);
                  patchState(store, {
                    preferences,
                    originalPreferences: preferences,
                    suppressed: response.member.data.data.emailStatus.suppressed,
                    loading: 'success' as const,
                    loadError: null,
                    ...(canManageDefaults && response.defaults
                      ? {
                          defaults: rowsFromWire(response.defaults.data.data.defaults),
                          originalDefaults: rowsFromWire(response.defaults.data.data.defaults),
                          defaultsLoading: 'success' as const,
                          defaultsError: null,
                        }
                      : {}),
                  });
                },
                error: (error) => {
                  const apiError = toApiError(error);
                  patchState(store, { loading: 'error' as const, loadError: apiError });
                  if (canManageDefaults) {
                    patchState(store, {
                      defaultsLoading: 'error' as const,
                      defaultsError: apiError,
                    });
                  }
                },
              }),
              catchError(() => EMPTY),
            );
          }),
        ),
      );

      const save = rxMethod<void>(
        pipe(
          exhaustMap(() => {
            const changes = changedRows(store.preferences(), store.originalPreferences());
            if (changes.length === 0) return EMPTY;
            patchState(store, { saving: 'saving' as const, saveError: null });
            return api.updatePreferences(changes).pipe(
              tap({
                next: ({ data }) => {
                  const preferences = rowsFromWire(data.data.preferences);
                  patchState(store, {
                    preferences,
                    originalPreferences: preferences,
                    suppressed: data.data.emailStatus.suppressed,
                    saving: 'success' as const,
                    saveError: null,
                  });
                },
                error: (error) =>
                  patchState(store, { saving: 'error' as const, saveError: toApiError(error) }),
              }),
              catchError(() => EMPTY),
            );
          }),
        ),
      );

      const saveDefaults = rxMethod<void>(
        pipe(
          exhaustMap(() => {
            if (!permissions.has('settings.manage')) return EMPTY;
            const changes = changedRows(store.defaults(), store.originalDefaults());
            if (changes.length === 0) return EMPTY;
            patchState(store, { defaultsSaving: 'saving' as const, defaultsSaveError: null });
            return api.updateDefaults(changes).pipe(
              tap({
                next: ({ data }) => {
                  const defaults = rowsFromWire(data.data.defaults);
                  patchState(store, {
                    defaults,
                    originalDefaults: defaults,
                    defaultsSaving: 'success' as const,
                    defaultsSaveError: null,
                  });
                },
                error: (error) =>
                  patchState(store, {
                    defaultsSaving: 'error' as const,
                    defaultsSaveError: toApiError(error),
                  }),
              }),
              catchError(() => EMPTY),
            );
          }),
        ),
      );

      const reenableEmail = rxMethod<void>(
        pipe(
          exhaustMap(() => {
            patchState(store, { reenableLoading: true });
            return api.reenableEmail().pipe(
              tap({ error: () => patchState(store, { reenableLoading: false }) }),
              switchMap(() => {
                patchState(store, { reenableLoading: false });
                load();
                return EMPTY;
              }),
              catchError(() => EMPTY),
            );
          }),
        ),
      );

      function updateRows(
        field: 'preferences' | 'defaults',
        kind: NotificationKind,
        changes: Partial<Pick<PreferenceRow, 'enabled' | 'mode'>>,
      ): void {
        patchState(store, (state) => ({
          [field]: state[field].map((row) => (row.kind === kind ? { ...row, ...changes } : row)),
          ...(field === 'preferences'
            ? { saving: 'idle' as const, saveError: null }
            : { defaultsSaving: 'idle' as const, defaultsSaveError: null }),
        }));
      }

      return {
        load,
        save,
        saveDefaults,
        reenableEmail,
        retry: load,
        setPreference: (
          kind: NotificationKind,
          changes: Partial<Pick<PreferenceRow, 'enabled' | 'mode'>>,
        ) => updateRows('preferences', kind, changes),
        setDefault: (
          kind: NotificationKind,
          changes: Partial<Pick<PreferenceRow, 'enabled' | 'mode'>>,
        ) => updateRows('defaults', kind, changes),
        preferencesDirty: () =>
          changedRows(store.preferences(), store.originalPreferences()).length > 0,
        defaultsDirty: () => changedRows(store.defaults(), store.originalDefaults()).length > 0,
      };
    },
  ),
  withHooks((store) => ({
    onInit(): void {
      store.load();
    },
  })),
  withTenantScope({
    initialState,
    reload: (store) => store.load(),
  }),
);
