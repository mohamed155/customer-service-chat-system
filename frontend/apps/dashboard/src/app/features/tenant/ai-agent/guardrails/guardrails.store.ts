import { inject } from '@angular/core';
import { Store } from '@ngrx/store';
import { patchState, signalStore, withHooks, withMethods, withState } from '@ngrx/signals';
import { rxMethod } from '@ngrx/signals/rxjs-interop';
import { catchError, EMPTY, exhaustMap, pipe, switchMap, tap } from 'rxjs';
import { PermissionsService } from '../../../../core/authz/permissions.service';
import { ApiError } from '../../../../core/api/api.models';
import { GuardrailSettings } from '../../../../core/api/ai-agent.models';
import { toApiError } from '../../../../core/errors/api-error';
import { selectActiveTenant } from '../../../../core/state/tenant-context.feature';
import { withTenantScope } from '../../../../core/state/tenant-scope';
import { GuardrailsApiService } from './guardrails-api.service';

export type GuardrailMode = GuardrailSettings['outputLinks'];
export type GuardrailAbuseAction = GuardrailSettings['abuseAction'];

export interface GuardrailDraft {
  outputPersonalData: GuardrailSettings['outputPersonalData'];
  outputLinks: GuardrailSettings['outputLinks'];
  linkAllowlistText: string;
  maskProviderInput: boolean;
  abuseAction: GuardrailSettings['abuseAction'];
  abuseTermsText: string;
}

type LoadStatus = 'loading' | 'success' | 'error';
type SaveStatus = 'idle' | 'saving' | 'success' | 'error';

interface GuardrailsState {
  settings: GuardrailSettings | null;
  draft: GuardrailDraft | null;
  status: LoadStatus;
  error: ApiError | null;
  saveStatus: SaveStatus;
  saveError: ApiError | null;
  conflict: boolean;
  validationError: boolean;
}

const initialState: GuardrailsState = {
  settings: null,
  draft: null,
  status: 'loading',
  error: null,
  saveStatus: 'idle',
  saveError: null,
  conflict: false,
  validationError: false,
};

export function parseLineList(value: string): string[] {
  return value
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0);
}

function toDraft(settings: GuardrailSettings): GuardrailDraft {
  return {
    outputPersonalData: settings.outputPersonalData,
    outputLinks: settings.outputLinks,
    linkAllowlistText: settings.linkAllowlist.join('\n'),
    maskProviderInput: settings.maskProviderInput,
    abuseAction: settings.abuseAction,
    abuseTermsText: settings.abuseTerms.join('\n'),
  };
}

function toPayload(draft: GuardrailDraft, version: number): GuardrailSettings {
  return {
    outputPersonalData: draft.outputPersonalData,
    outputLinks: draft.outputLinks,
    linkAllowlist: parseLineList(draft.linkAllowlistText),
    maskProviderInput: draft.maskProviderInput,
    abuseAction: draft.abuseAction,
    abuseTerms: parseLineList(draft.abuseTermsText),
    version,
  };
}

function sameSettings(settings: GuardrailSettings, draft: GuardrailDraft): boolean {
  const payload = toPayload(draft, settings.version);
  return (
    payload.outputPersonalData === settings.outputPersonalData &&
    payload.outputLinks === settings.outputLinks &&
    payload.linkAllowlist.length === settings.linkAllowlist.length &&
    payload.linkAllowlist.every((value, index) => value === settings.linkAllowlist[index]) &&
    payload.maskProviderInput === settings.maskProviderInput &&
    payload.abuseAction === settings.abuseAction &&
    payload.abuseTerms.length === settings.abuseTerms.length &&
    payload.abuseTerms.every((value, index) => value === settings.abuseTerms[index])
  );
}

export const GuardrailsStore = signalStore(
  withState(initialState),
  withMethods(
    (store, api = inject(GuardrailsApiService), permissions = inject(PermissionsService)) => {
      const globalStore = inject(Store, { optional: true });
      const activeTenant = globalStore?.selectSignal(selectActiveTenant) ?? (() => null);
      const load = rxMethod<void>(
        pipe(
          tap(() =>
            patchState(store, {
              status: 'loading' as const,
              error: null,
              conflict: false,
              validationError: false,
              saveError: null,
            }),
          ),
          switchMap(() =>
            api.get().pipe(
              tap(({ data }) =>
                patchState(store, {
                  settings: data,
                  draft: toDraft(data),
                  status: 'success' as const,
                  error: null,
                  saveStatus: 'idle' as const,
                  saveError: null,
                  conflict: false,
                  validationError: false,
                }),
              ),
              catchError((error: unknown) => {
                patchState(store, { status: 'error' as const, error: toApiError(error) });
                return EMPTY;
              }),
            ),
          ),
        ),
      );
      const save = rxMethod<void>(
        pipe(
          exhaustMap(() => {
            const settings = store.settings();
            const draft = store.draft();
            if (!settings || !draft || !permissions.has('ai_agent.manage')) return EMPTY;
            const tenantId = activeTenant()?.id ?? null;
            const payload = toPayload(draft, settings.version);
            patchState(store, {
              saveStatus: 'saving' as const,
              saveError: null,
              conflict: false,
              validationError: false,
            });
            return api.update(payload).pipe(
              tap(({ data }) => {
                if ((activeTenant()?.id ?? null) !== tenantId) return;
                patchState(store, {
                  settings: data,
                  draft: toDraft(data),
                  saveStatus: 'success' as const,
                  saveError: null,
                });
              }),
              catchError((error: unknown) => {
                if ((activeTenant()?.id ?? null) !== tenantId) return EMPTY;
                const apiError = toApiError(error);
                if (apiError.status === 409) {
                  patchState(store, {
                    saveStatus: 'error' as const,
                    conflict: true,
                    saveError: apiError,
                  });
                } else if (apiError.status === 422) {
                  patchState(store, {
                    saveStatus: 'error' as const,
                    validationError: true,
                    saveError: apiError,
                  });
                } else {
                  patchState(store, { saveStatus: 'error' as const, saveError: apiError });
                }
                return EMPTY;
              }),
            );
          }),
        ),
      );
      return {
        load,
        save,
        retry: () => load(),
        setOutputPersonalData: (value: GuardrailDraft['outputPersonalData']) =>
          patchState(store, (state) =>
            state.draft
              ? {
                  draft: { ...state.draft, outputPersonalData: value },
                  saveStatus: 'idle' as const,
                }
              : {},
          ),
        setOutputLinks: (value: GuardrailDraft['outputLinks']) =>
          patchState(store, (state) =>
            state.draft
              ? { draft: { ...state.draft, outputLinks: value }, saveStatus: 'idle' as const }
              : {},
          ),
        setLinkAllowlistText: (value: string) =>
          patchState(store, (state) =>
            state.draft
              ? { draft: { ...state.draft, linkAllowlistText: value }, saveStatus: 'idle' as const }
              : {},
          ),
        setMaskProviderInput: (value: boolean) =>
          patchState(store, (state) =>
            state.draft
              ? { draft: { ...state.draft, maskProviderInput: value }, saveStatus: 'idle' as const }
              : {},
          ),
        setAbuseAction: (value: GuardrailDraft['abuseAction']) =>
          patchState(store, (state) =>
            state.draft
              ? { draft: { ...state.draft, abuseAction: value }, saveStatus: 'idle' as const }
              : {},
          ),
        setAbuseTermsText: (value: string) =>
          patchState(store, (state) =>
            state.draft
              ? { draft: { ...state.draft, abuseTermsText: value }, saveStatus: 'idle' as const }
              : {},
          ),
        isDirty: () => {
          const settings = store.settings();
          const draft = store.draft();
          return settings !== null && draft !== null && !sameSettings(settings, draft);
        },
      };
    },
  ),
  withHooks({
    onInit(store) {
      store.load();
    },
  }),
  withTenantScope({
    initialState,
    reload: (store) => store.load(),
  }),
);
