import { inject } from '@angular/core';
import { Store } from '@ngrx/store';
import { patchState, signalStore, withHooks, withMethods, withState } from '@ngrx/signals';
import { rxMethod } from '@ngrx/signals/rxjs-interop';
import { catchError, EMPTY, exhaustMap, pipe, switchMap, tap } from 'rxjs';
import { PermissionsService } from '../../../core/authz/permissions.service';
import { SlaSettings, SlaSettingsApiService } from '../../../core/api/sla-settings-api.service';
import { ApiError } from '../../../core/api/api.models';
import { toApiError } from '../../../core/errors/api-error';
import { selectActiveTenant } from '../../../core/state/tenant-context.feature';
import { withTenantScope } from '../../../core/state/tenant-scope';

type LoadStatus = 'pending' | 'loading' | 'success' | 'error';
type SaveStatus = 'idle' | 'saving' | 'success' | 'error';

interface SlaSettingsState {
  settings: SlaSettings;
  original: SlaSettings;
  status: LoadStatus;
  error: ApiError | null;
  saveStatus: SaveStatus;
  saveError: ApiError | null;
}

const initialSettings: SlaSettings = {
  first_response_target_seconds: null,
  resolution_target_seconds: null,
  pause_while_waiting_on_customer: false,
};
const initialState: SlaSettingsState = {
  settings: initialSettings,
  original: initialSettings,
  status: 'pending',
  error: null,
  saveStatus: 'idle',
  saveError: null,
};

function sameSettings(left: SlaSettings, right: SlaSettings): boolean {
  return (
    left.first_response_target_seconds === right.first_response_target_seconds &&
    left.resolution_target_seconds === right.resolution_target_seconds &&
    left.pause_while_waiting_on_customer === right.pause_while_waiting_on_customer
  );
}

export const SlaSettingsStore = signalStore(
  withState(initialState),
  withMethods(
    (store, api = inject(SlaSettingsApiService), permissions = inject(PermissionsService)) => {
      const globalStore = inject(Store, { optional: true });
      const activeTenant = globalStore?.selectSignal(selectActiveTenant) ?? (() => null);
      const load = rxMethod<void>(
        pipe(
          switchMap(() => {
            patchState(store, { status: 'loading' as const, error: null });
            return api.get().pipe(
              tap(({ data }) =>
                patchState(store, {
                  settings: data,
                  original: data,
                  status: 'success' as const,
                  error: null,
                }),
              ),
              catchError((error: unknown) => {
                patchState(store, { status: 'error' as const, error: toApiError(error) });
                return EMPTY;
              }),
            );
          }),
        ),
      );
      const save = rxMethod<SlaSettings>(
        pipe(
          exhaustMap((settings) => {
            if (!permissions.has('settings.manage')) return EMPTY;
            const tenantId = activeTenant()?.id ?? null;
            patchState(store, { settings, saveStatus: 'saving' as const, saveError: null });
            return api.update(settings).pipe(
              tap({
                next: ({ data }) => {
                  if ((activeTenant()?.id ?? null) !== tenantId) return;
                  patchState(store, {
                    settings: data,
                    original: data,
                    saveStatus: 'success' as const,
                    saveError: null,
                  });
                },
                error: (error) => {
                  if ((activeTenant()?.id ?? null) !== tenantId) return;
                  patchState(store, { saveStatus: 'error' as const, saveError: toApiError(error) });
                },
              }),
              catchError(() => EMPTY),
            );
          }),
        ),
      );
      return {
        load,
        save,
        isDirty: () => !sameSettings(store.settings(), store.original()),
        retry: () => load(),
      };
    },
  ),
  withHooks((store) => ({ onInit: () => store.load() })),
  withTenantScope({ initialState, reload: (store) => store.load() }),
);
