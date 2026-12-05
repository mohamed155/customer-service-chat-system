import { provideZonelessChangeDetection } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { provideMockStore } from '@ngrx/store/testing';
import { provideTaiga } from '@taiga-ui/core';
import { of, throwError } from 'rxjs';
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
});
