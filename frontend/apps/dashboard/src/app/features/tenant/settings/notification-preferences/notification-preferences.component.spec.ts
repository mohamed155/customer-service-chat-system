import { provideZonelessChangeDetection } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { provideMockStore } from '@ngrx/store/testing';
import { provideTaiga } from '@taiga-ui/core';
import { of, Subject, throwError } from 'rxjs';
import { Permission } from '../../../../core/authz/permissions';
import { PermissionsService } from '../../../../core/authz/permissions.service';
import { NotificationPreferencesApiService } from '../../../../core/api/notification-preferences-api.service';
import { NOTIFICATION_KINDS } from './notification-preferences.store';
import { NotificationPreferencesComponent } from './notification-preferences.component';

describe('NotificationPreferencesComponent', () => {
  let api: {
    getPreferences: ReturnType<typeof vi.fn>;
    updatePreferences: ReturnType<typeof vi.fn>;
    reenableEmail: ReturnType<typeof vi.fn>;
    getDefaults: ReturnType<typeof vi.fn>;
    updateDefaults: ReturnType<typeof vi.fn>;
  };

  beforeEach(() => {
    const preferences = NOTIFICATION_KINDS.map((kind) => ({
      kind,
      enabled: true,
      mode: 'immediate',
      source: 'platform',
    }));
    api = {
      getPreferences: vi.fn(() =>
        of({ data: { data: { preferences, emailStatus: { suppressed: true } } } }),
      ),
      updatePreferences: vi.fn(() =>
        of({ data: { data: { preferences, emailStatus: { suppressed: false } } } }),
      ),
      reenableEmail: vi.fn(() => of({ data: undefined })),
      getDefaults: vi.fn(() => of({ data: { data: { defaults: preferences } } })),
      updateDefaults: vi.fn(() => of({ data: { data: { defaults: preferences } } })),
    };
  });

  function mount(permissions: Permission[] = []) {
    TestBed.configureTestingModule({
      imports: [NotificationPreferencesComponent],
      providers: [
        provideTaiga(),
        provideZonelessChangeDetection(),
        provideRouter([]),
        provideMockStore({
          initialState: { tenantContext: { activeTenant: { id: 'tenant-1' }, status: 'idle' } },
        }),
        {
          provide: PermissionsService,
          useValue: { has: (permission: Permission) => permissions.includes(permission) },
        },
        { provide: NotificationPreferencesApiService, useValue: api },
      ],
    });
    const fixture = TestBed.createComponent(NotificationPreferencesComponent);
    fixture.detectChanges();
    return fixture;
  }

  it('renders four accessible preference switches with source text', async () => {
    const fixture = mount();
    await fixture.whenStable();
    fixture.detectChanges();
    const element = fixture.nativeElement as HTMLElement;
    expect(element.querySelectorAll('input[type="checkbox"]')).toHaveLength(4);
    expect(element.textContent).toContain('New escalation');
    expect(element.textContent).toContain('platform default');
    const checkbox = element.querySelector<HTMLInputElement>('input[type="checkbox"]');
    expect(checkbox?.tabIndex).toBe(0);
    expect(checkbox?.labels?.length).toBeGreaterThan(0);
  });

  it('enables save when a preference changes and confirms a successful save', async () => {
    const fixture = mount();
    await fixture.whenStable();
    fixture.detectChanges();
    const element = fixture.nativeElement as HTMLElement;
    const checkbox = element.querySelector<HTMLInputElement>('input[type="checkbox"]');
    if (!checkbox) throw new Error('preference checkbox should be present');
    checkbox.click();
    fixture.detectChanges();
    const save = Array.from(element.querySelectorAll('button')).find((button) =>
      button.textContent?.includes('Save preferences'),
    );
    expect(save?.disabled).toBe(false);
    save?.click();
    fixture.detectChanges();
    expect(api.updatePreferences).toHaveBeenCalledOnce();
    expect(element.textContent).toContain('Your changes have been saved.');
  });

  it('shows load errors with retry', async () => {
    api.getPreferences.mockReturnValue(
      throwError(() => ({
        status: 503,
        code: 'service_unavailable',
        message: '',
        requestId: 'request-7',
      })),
    );
    const fixture = mount();
    await fixture.whenStable();
    fixture.detectChanges();
    expect((fixture.nativeElement as HTMLElement).textContent).toContain('Try again');
    expect((fixture.nativeElement as HTMLElement).textContent).toContain('request7');
  });

  it('offers re-enable when email is suppressed', async () => {
    const fixture = mount();
    await fixture.whenStable();
    fixture.detectChanges();
    const button = Array.from(
      (fixture.nativeElement as HTMLElement).querySelectorAll('button'),
    ).find((candidate) => candidate.textContent?.includes('Re-enable email'));
    button?.click();
    expect(api.reenableEmail).toHaveBeenCalledOnce();
    expect(api.getPreferences).toHaveBeenCalledTimes(2);
  });

  it('hides workspace defaults without settings.manage', async () => {
    const hidden = mount();
    await hidden.whenStable();
    hidden.detectChanges();
    expect((hidden.nativeElement as HTMLElement).textContent).not.toContain('Workspace defaults');
    expect(api.getDefaults).not.toHaveBeenCalled();
  });

  it('shows and requests workspace defaults with settings.manage', async () => {
    const fixture = mount(['settings.manage']);
    await fixture.whenStable();
    fixture.detectChanges();
    expect((fixture.nativeElement as HTMLElement).textContent).toContain('Workspace defaults');
    expect(api.getDefaults).toHaveBeenCalledOnce();
  });

  it('keeps member controls available when workspace defaults fail to load', async () => {
    api.getDefaults.mockReturnValue(
      throwError(() => ({ status: 503, code: 'service_unavailable', requestId: 'defaults-1' })),
    );
    const fixture = mount(['settings.manage']);
    await fixture.whenStable();
    fixture.detectChanges();

    const element = fixture.nativeElement as HTMLElement;
    expect(element.querySelectorAll('input[type="checkbox"]')).toHaveLength(4);
    expect(element.textContent).toContain('New escalation');
    expect(element.querySelector('app-error-reference')).not.toBeNull();
    expect(element.querySelectorAll('button').length).toBeGreaterThan(0);
    Array.from(element.querySelectorAll('button'))
      .find((button) => button.textContent?.includes('Try again'))
      ?.click();
    await fixture.whenStable();
    fixture.detectChanges();
    expect(api.getPreferences).toHaveBeenCalledOnce();
    expect(api.getDefaults).toHaveBeenCalledTimes(2);
  });

  it('explains that in-app notifications continue when every email kind is off', async () => {
    const disabled = NOTIFICATION_KINDS.map((kind) => ({
      kind,
      enabled: false,
      mode: 'immediate',
      source: 'member',
    }));
    api.getPreferences.mockReturnValue(
      of({ data: { data: { preferences: disabled, emailStatus: { suppressed: false } } } }),
    );
    const fixture = mount();
    await fixture.whenStable();
    fixture.detectChanges();

    const element = fixture.nativeElement as HTMLElement;
    expect(element.querySelectorAll('input[type="checkbox"]')).toHaveLength(4);
    expect(element.textContent).toContain(
      'No notification email will be sent. In-app notifications will still arrive.',
    );
  });

  it('disables member controls and save while a member update is pending', async () => {
    const saveResponse = new Subject<unknown>();
    api.updatePreferences.mockReturnValue(saveResponse);
    const fixture = mount();
    await fixture.whenStable();
    fixture.detectChanges();
    const element = fixture.nativeElement as HTMLElement;
    const checkbox = element.querySelector<HTMLInputElement>('input[type="checkbox"]')!;
    checkbox.click();
    fixture.detectChanges();
    Array.from(element.querySelectorAll('button'))
      .find((button) => button.textContent?.includes('Save preferences'))
      ?.click();
    fixture.detectChanges();

    expect(checkbox.disabled).toBe(true);
    expect(element.querySelector('select')?.disabled).toBe(true);
    expect(element.querySelector('.rows')?.getAttribute('aria-busy')).toBe('true');
    expect(
      Array.from(element.querySelectorAll('button')).find((button) =>
        button.textContent?.includes('Saving'),
      )?.disabled,
    ).toBe(true);
    saveResponse.next({ data: { data: { preferences: [], emailStatus: { suppressed: false } } } });
    saveResponse.complete();
  });

  it('disables workspace default controls and save while a defaults update is pending', async () => {
    const saveResponse = new Subject<unknown>();
    api.updateDefaults.mockReturnValue(saveResponse);
    const fixture = mount(['settings.manage']);
    await fixture.whenStable();
    fixture.detectChanges();
    const element = fixture.nativeElement as HTMLElement;
    const defaultCheckbox = element.querySelectorAll<HTMLInputElement>('input[type="checkbox"]')[4];
    defaultCheckbox.click();
    fixture.detectChanges();
    Array.from(element.querySelectorAll('button'))
      .find((button) => button.textContent?.includes('Save workspace defaults'))
      ?.click();
    fixture.detectChanges();

    expect(defaultCheckbox.disabled).toBe(true);
    expect(element.querySelectorAll('select')[4]?.disabled).toBe(true);
    expect(element.querySelectorAll('.rows')[1]?.getAttribute('aria-busy')).toBe('true');
    expect(
      Array.from(element.querySelectorAll('button')).find((button) =>
        button.textContent?.includes('Saving'),
      )?.disabled,
    ).toBe(true);
    saveResponse.next({ data: { data: { defaults: [] } } });
    saveResponse.complete();
  });

  it('shows a localized re-enable error with its request reference', async () => {
    api.reenableEmail.mockReturnValue(
      throwError(() => ({ status: 503, code: 'service_unavailable', requestId: 'req-98765432' })),
    );
    const fixture = mount();
    await fixture.whenStable();
    fixture.detectChanges();
    Array.from((fixture.nativeElement as HTMLElement).querySelectorAll('button'))
      .find((button) => button.textContent?.includes('Re-enable email'))
      ?.click();
    fixture.detectChanges();

    const element = fixture.nativeElement as HTMLElement;
    expect(element.textContent).toContain('temporarily unavailable');
    expect(element.textContent).toContain('98765432');
  });
});
