import { TestBed } from '@angular/core/testing';
import { of, Subject, throwError } from 'rxjs';
import { PermissionsService } from '../../../../core/authz/permissions.service';
import { NotificationPreferencesApiService } from '../../../../core/api/notification-preferences-api.service';
import {
  provideTenantStore,
  tenantStore,
  testTenant,
} from '../../../../core/state/testing/tenant-store.testing';
import { NotificationPreferencesStore, NOTIFICATION_KINDS } from './notification-preferences.store';

describe('NotificationPreferencesStore', () => {
  const preferences = NOTIFICATION_KINDS.map((kind) => ({
    kind,
    enabled: true,
    mode: 'immediate',
    source: 'platform',
  }));
  const api = {
    getPreferences: vi.fn(),
    updatePreferences: vi.fn(),
    reenableEmail: vi.fn(),
    getDefaults: vi.fn(),
    updateDefaults: vi.fn(),
  };
  const permissions = { has: vi.fn() };

  beforeEach(() => {
    vi.resetAllMocks();
    permissions.has.mockReturnValue(false);
    api.getPreferences.mockReturnValue(
      of({ data: { data: { preferences, emailStatus: { suppressed: false } } } }),
    );
    api.getDefaults.mockReturnValue(of({ data: { data: { defaults: preferences } } }));
    api.updatePreferences.mockReturnValue(
      of({ data: { data: { preferences, emailStatus: { suppressed: false } } } }),
    );
    api.updateDefaults.mockReturnValue(of({ data: { data: { defaults: preferences } } }));
    api.reenableEmail.mockReturnValue(of({ data: undefined }));
  });

  function createStore() {
    TestBed.configureTestingModule({
      providers: [
        NotificationPreferencesStore,
        { provide: NotificationPreferencesApiService, useValue: api },
        { provide: PermissionsService, useValue: permissions },
      ],
    });
    return TestBed.inject(NotificationPreferencesStore);
  }

  it('loads all four member preferences and suppression state', () => {
    const store = createStore();

    expect(api.getPreferences).toHaveBeenCalledOnce();
    expect(store.preferences()).toHaveLength(4);
    expect(store.loading()).toBe('success');
    expect(store.suppressed()).toBe(false);
  });

  it('sends only changed kinds when saving', () => {
    const store = createStore();
    store.setPreference('conversation.assigned', { enabled: false, mode: 'digest' });
    store.save();

    expect(api.updatePreferences).toHaveBeenCalledWith([
      { kind: 'conversation.assigned', enabled: false, mode: 'digest' },
    ]);
    expect(store.saving()).toBe('success');
  });

  it('retains member edits after a failed save', () => {
    api.updatePreferences.mockReturnValue(
      throwError(() => ({
        status: 503,
        code: 'service_unavailable',
        message: '',
        requestId: 'r1',
      })),
    );
    const store = createStore();
    store.setPreference('escalation.new', { enabled: false });
    store.save();

    expect(store.preferences()[0].enabled).toBe(false);
    expect(store.preferencesDirty()).toBe(true);
    expect(store.saveError()?.requestId).toBe('r1');
  });

  it('reloads member preferences after re-enabling email', () => {
    const store = createStore();
    api.getPreferences.mockClear();
    store.reenableEmail();

    expect(api.reenableEmail).toHaveBeenCalledOnce();
    expect(api.getPreferences).toHaveBeenCalledOnce();
  });

  it('refreshes inherited values after defaults save while retaining dirty member rows', () => {
    permissions.has.mockReturnValue(true);
    const inheritedRefresh = preferences.map((row) => ({ ...row }));
    inheritedRefresh[1] = { ...inheritedRefresh[1], enabled: false, source: 'tenant' };
    api.getPreferences
      .mockReturnValueOnce(
        of({ data: { data: { preferences, emailStatus: { suppressed: false } } } }),
      )
      .mockReturnValueOnce(
        of({
          data: {
            data: { preferences: inheritedRefresh, emailStatus: { suppressed: false } },
          },
        }),
      );
    const store = createStore();
    store.setPreference('escalation.new', { enabled: false });
    store.setDefault('tool.approval_required', { enabled: false });
    store.saveDefaults();

    expect(store.preferences()[0].enabled).toBe(false);
    expect(store.preferences()[1]).toMatchObject({ enabled: false, source: 'tenant' });
    expect(store.preferencesDirty()).toBe(true);
    expect(store.defaultsSaving()).toBe('success');
  });

  it('does not replace preference rows when re-enable refreshes suppression state', () => {
    const store = createStore();
    store.setPreference('escalation.new', { enabled: false, mode: 'digest' });
    store.reenableEmail();

    expect(store.preferences()[0]).toMatchObject({ enabled: false, mode: 'digest' });
    expect(store.preferencesDirty()).toBe(true);
  });

  it('retains a re-enable API error for retry and clears it on the next attempt', () => {
    api.reenableEmail
      .mockReturnValueOnce(
        throwError(() => ({ status: 503, code: 'service_unavailable', requestId: 'req-42' })),
      )
      .mockReturnValueOnce(of({ data: undefined }));
    const store = createStore();
    store.reenableEmail();
    expect(store.reenableError()?.requestId).toBe('req-42');
    store.reenableEmail();
    expect(store.reenableError()).toBeNull();
  });

  it('ignores a member-save response after the active tenant changes', () => {
    const saveResponse = new Subject<{
      data: { data: { preferences: typeof preferences; emailStatus: { suppressed: boolean } } };
    }>();
    api.updatePreferences.mockReturnValue(saveResponse);
    TestBed.configureTestingModule({
      providers: [
        provideTenantStore(),
        NotificationPreferencesStore,
        { provide: NotificationPreferencesApiService, useValue: api },
        { provide: PermissionsService, useValue: permissions },
      ],
    });
    tenantStore().activate(testTenant('tenant-1'));
    const secondTenantPreferences = preferences.map((row) => ({ ...row, enabled: false }));
    api.getPreferences
      .mockReturnValueOnce(
        of({ data: { data: { preferences, emailStatus: { suppressed: false } } } }),
      )
      .mockReturnValueOnce(
        of({
          data: {
            data: {
              preferences: secondTenantPreferences,
              emailStatus: { suppressed: false },
            },
          },
        }),
      );
    const store = TestBed.inject(NotificationPreferencesStore);
    store.setPreference('escalation.new', { enabled: false });
    store.save();
    tenantStore().switchTo(testTenant('tenant-2'));
    saveResponse.next({
      data: { data: { preferences, emailStatus: { suppressed: false } } },
    });

    expect(store.preferences().every((row) => row.enabled === false)).toBe(true);
    expect(store.saving()).toBe('idle');
  });

  it('requests and saves workspace defaults only with settings.manage', () => {
    permissions.has.mockReturnValue(true);
    const store = createStore();
    expect(api.getDefaults).toHaveBeenCalledOnce();
    store.setDefault('tool.approval_required', { enabled: false });
    store.saveDefaults();

    expect(api.updateDefaults).toHaveBeenCalledWith([
      { kind: 'tool.approval_required', enabled: false, mode: 'immediate' },
    ]);
  });

  it('never requests defaults without settings.manage', () => {
    createStore();
    expect(api.getDefaults).not.toHaveBeenCalled();
    expect(api.updateDefaults).not.toHaveBeenCalled();
  });

  it('resets and reloads preferences when the active tenant changes', () => {
    TestBed.configureTestingModule({
      providers: [
        provideTenantStore(),
        NotificationPreferencesStore,
        { provide: NotificationPreferencesApiService, useValue: api },
        { provide: PermissionsService, useValue: permissions },
      ],
    });
    tenantStore().activate(testTenant('tenant-1'));
    const store = TestBed.inject(NotificationPreferencesStore);
    store.setPreference('escalation.new', { enabled: false });
    expect(store.preferences()[0].enabled).toBe(false);

    tenantStore().switchTo(testTenant('tenant-2'));

    expect(api.getPreferences).toHaveBeenCalledTimes(2);
    expect(store.preferences()[0].enabled).toBe(true);
    expect(store.loading()).toBe('success');
  });
});
