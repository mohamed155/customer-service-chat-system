import { TestBed } from '@angular/core/testing';
import { of, Subject, throwError } from 'rxjs';
import { PermissionsService } from '../../../../core/authz/permissions.service';
import { GuardrailSettings } from '../../../../core/api/ai-agent.models';
import {
  provideTenantStore,
  tenantStore,
  testTenant,
} from '../../../../core/state/testing/tenant-store.testing';
import { GuardrailsApiService } from './guardrails-api.service';
import { GuardrailsStore, parseLineList } from './guardrails.store';

describe('GuardrailsStore', () => {
  const settings: GuardrailSettings = {
    outputPersonalData: 'redact',
    outputLinks: 'off',
    linkAllowlist: ['support.example.com'],
    maskProviderInput: false,
    abuseAction: 'safe_reply',
    abuseTerms: ['bad phrase'],
    version: 8,
  };
  const api = { get: vi.fn(), update: vi.fn() };
  const permissions = { has: vi.fn() };

  beforeEach(() => {
    vi.resetAllMocks();
    api.get.mockReturnValue(of({ data: settings }));
    api.update.mockImplementation((payload: GuardrailSettings) =>
      of({ data: { ...payload, version: payload.version + 1 } }),
    );
    permissions.has.mockReturnValue(true);
  });

  function createStore(withTenant = false) {
    TestBed.configureTestingModule({
      providers: [
        GuardrailsStore,
        { provide: GuardrailsApiService, useValue: api },
        { provide: PermissionsService, useValue: permissions },
        ...(withTenant ? [provideTenantStore()] : []),
      ],
    });
    return TestBed.inject(GuardrailsStore);
  }

  it('loads the current settings into the editable draft', () => {
    const store = createStore();
    expect(api.get).toHaveBeenCalledOnce();
    expect(store.settings()).toEqual(settings);
    expect(store.draft()?.linkAllowlistText).toBe('support.example.com');
    expect(store.draft()?.abuseTermsText).toBe('bad phrase');
    expect(store.status()).toBe('success');
    expect(store.isDirty()).toBe(false);
  });

  it('trims line editors and sends every field with the loaded version', () => {
    const store = createStore();
    store.setOutputLinks('redact');
    store.setLinkAllowlistText('  help.example.com  \n\n docs.example.com\n ');
    store.setMaskProviderInput(true);
    store.setAbuseTermsText('  phrase one \n\n phrase two  \n');

    store.save();

    expect(api.update).toHaveBeenCalledWith({
      outputPersonalData: 'redact',
      outputLinks: 'redact',
      linkAllowlist: ['help.example.com', 'docs.example.com'],
      maskProviderInput: true,
      abuseAction: 'safe_reply',
      abuseTerms: ['phrase one', 'phrase two'],
      version: 8,
    });
    expect(store.saveStatus()).toBe('success');
    expect(store.settings()?.version).toBe(9);
    expect(store.isDirty()).toBe(false);
  });

  it('does not save for a user without ai_agent.manage', () => {
    permissions.has.mockImplementation((permission: string) => permission !== 'ai_agent.manage');
    const store = createStore();
    store.setOutputLinks('block');
    store.save();
    expect(api.update).not.toHaveBeenCalled();
  });

  it('marks a stale version as a conflict and retains the draft for reload', () => {
    api.update.mockReturnValue(
      throwError(() => ({ code: 'conflict', status: 409, requestId: 'guardrails-ref-2' })),
    );
    const store = createStore();
    store.setOutputLinks('block');
    store.save();
    expect(store.conflict()).toBe(true);
    expect(store.draft()?.outputLinks).toBe('block');
    expect(store.saveError()?.requestId).toBe('guardrails-ref-2');
  });

  it('marks server validation failures and retains their request reference', () => {
    api.update.mockReturnValue(
      throwError(() => ({
        code: 'unprocessable_entity',
        status: 422,
        requestId: 'guardrails-ref-3',
      })),
    );
    const store = createStore();
    store.setAbuseTermsText('x');
    store.save();
    expect(store.validationError()).toBe(true);
    expect(store.saveError()?.requestId).toBe('guardrails-ref-3');
  });

  it('parses newline lists by trimming lines and dropping empty entries', () => {
    expect(parseLineList(' one\r\n  \n two \n')).toEqual(['one', 'two']);
  });

  it('clears the previous tenant draft and loads the newly active tenant', () => {
    const nextSettings: GuardrailSettings = {
      ...settings,
      outputLinks: 'block',
      linkAllowlist: ['next.example.com'],
      version: 1,
    };
    api.get.mockReturnValue(of({ data: settings }));
    const store = createStore(true);
    tenantStore().activate(testTenant('one'));
    store.setOutputLinks('redact');
    api.get.mockReturnValue(of({ data: nextSettings }));
    api.get.mockClear();

    tenantStore().switchTo(testTenant('two'));

    expect(api.get).toHaveBeenCalledOnce();
    expect(store.settings()).toEqual(nextSettings);
    expect(store.draft()?.outputLinks).toBe('block');
    expect(store.draft()?.linkAllowlistText).toBe('next.example.com');
    expect(store.isDirty()).toBe(false);
  });

  it('does not apply an in-flight save result after switching tenants', () => {
    const saveResponse = new Subject<{ data: GuardrailSettings }>();
    api.update.mockReturnValue(saveResponse);
    api.get.mockReturnValue(of({ data: settings }));
    const store = createStore(true);
    tenantStore().activate(testTenant('one'));
    store.setOutputLinks('block');
    store.save();

    tenantStore().switchTo(testTenant('two'));
    saveResponse.next({ data: { ...settings, outputLinks: 'block', version: 9 } });

    expect(store.settings()).toEqual(settings);
    expect(store.draft()?.outputLinks).toBe('off');
  });
});
