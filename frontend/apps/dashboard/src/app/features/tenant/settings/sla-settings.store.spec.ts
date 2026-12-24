import { TestBed } from '@angular/core/testing';
import { of, throwError } from 'rxjs';
import { Permission } from '../../../core/authz/permissions';
import { PermissionsService } from '../../../core/authz/permissions.service';
import { SlaSettingsApiService, SlaSettings } from '../../../core/api/sla-settings-api.service';
import {
  provideTenantStore,
  tenantStore,
  testTenant,
} from '../../../core/state/testing/tenant-store.testing';
import { SlaSettingsStore } from './sla-settings.store';

describe('SlaSettingsStore', () => {
  const settings: SlaSettings = {
    first_response_target_seconds: 900,
    resolution_target_seconds: 7200,
    pause_while_waiting_on_customer: true,
  };
  const api = { get: vi.fn(), update: vi.fn() };
  const permissions = { has: vi.fn() };

  beforeEach(() => {
    vi.resetAllMocks();
    api.get.mockReturnValue(of({ data: settings }));
    api.update.mockImplementation((value: SlaSettings) => of({ data: value }));
    permissions.has.mockReturnValue(true);
  });

  function createStore(withTenant = false) {
    TestBed.configureTestingModule({
      providers: [
        SlaSettingsStore,
        { provide: SlaSettingsApiService, useValue: api },
        { provide: PermissionsService, useValue: permissions },
        ...(withTenant ? [provideTenantStore()] : []),
      ],
    });
    return TestBed.inject(SlaSettingsStore);
  }

  it('loads the current tenant SLA settings', () => {
    const store = createStore();
    expect(api.get).toHaveBeenCalledOnce();
    expect(store.settings()).toEqual(settings);
    expect(store.status()).toBe('success');
    expect(store.isDirty()).toBe(false);
  });

  it('saves all settings and tracks a successful save', () => {
    const store = createStore();
    const changed = { ...settings, first_response_target_seconds: 1800 };
    store.save(changed);
    expect(api.update).toHaveBeenCalledWith(changed);
    expect(store.settings()).toEqual(changed);
    expect(store.isDirty()).toBe(false);
    expect(store.saveStatus()).toBe('success');
  });

  it('does not save for a user without settings.manage', () => {
    permissions.has.mockImplementation(
      (permission: Permission) => permission !== 'settings.manage',
    );
    const store = createStore();
    store.save({ ...settings, first_response_target_seconds: 1800 });
    expect(api.update).not.toHaveBeenCalled();
  });

  it('retains a failed save error and request reference', () => {
    api.update.mockReturnValue(
      throwError(() => ({ status: 503, code: 'service_unavailable', requestId: 'sla-ref-2' })),
    );
    const store = createStore();
    const changed = { ...settings, resolution_target_seconds: 3600 };
    store.save(changed);
    expect(store.settings()).toEqual(changed);
    expect(store.isDirty()).toBe(true);
    expect(store.saveStatus()).toBe('error');
    expect(store.saveError()?.requestId).toBe('sla-ref-2');
  });

  it('clears the previous tenant settings and loads the next tenant', () => {
    const store = createStore(true);
    tenantStore().activate(testTenant('one'));
    expect(store.settings()).toEqual(settings);
    api.get.mockClear();
    const next = { ...settings, first_response_target_seconds: 3600 };
    api.get.mockReturnValue(of({ data: next }));
    tenantStore().switchTo(testTenant('two'));
    expect(api.get).toHaveBeenCalledOnce();
    expect(store.settings()).toEqual(next);
  });
});
