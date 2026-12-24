import { provideZonelessChangeDetection } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { provideMockStore } from '@ngrx/store/testing';
import { provideTaiga } from '@taiga-ui/core';
import { of, throwError } from 'rxjs';
import { Permission } from '../../../core/authz/permissions';
import { PermissionsService } from '../../../core/authz/permissions.service';
import { SlaSettingsApiService, SlaSettings } from '../../../core/api/sla-settings-api.service';
import { SlaSettingsComponent } from './sla-settings.component';

describe('SlaSettingsComponent', () => {
  const settings: SlaSettings = {
    first_response_target_seconds: 900,
    resolution_target_seconds: 7200,
    pause_while_waiting_on_customer: false,
  };
  let api: { get: ReturnType<typeof vi.fn>; update: ReturnType<typeof vi.fn> };

  beforeEach(() => {
    api = {
      get: vi.fn(() => of({ data: settings })),
      update: vi.fn((value: SlaSettings) => of({ data: value })),
    };
  });

  function mount(permissions: Permission[] = ['settings.manage']) {
    TestBed.configureTestingModule({
      imports: [SlaSettingsComponent],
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
        { provide: SlaSettingsApiService, useValue: api },
      ],
    });
    const fixture = TestBed.createComponent(SlaSettingsComponent);
    fixture.detectChanges();
    return fixture;
  }

  it('loads the existing values and allows saving edits', async () => {
    const fixture = mount();
    await fixture.whenStable();
    fixture.detectChanges();
    const element = fixture.nativeElement as HTMLElement;
    const first = element.querySelector<HTMLInputElement>('#sla-first-response');
    expect(first?.value).toBe('15');
    if (!first) throw new Error('first response target should render');
    first.value = '30';
    first.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    const save = Array.from(element.querySelectorAll('button')).find((button) =>
      button.textContent?.includes('Save changes'),
    );
    expect(save?.disabled).toBe(false);
    save?.click();
    expect(api.update).toHaveBeenCalledWith({ ...settings, first_response_target_seconds: 1800 });
  });

  it('validates the backend range and supports hour conversion', async () => {
    const fixture = mount();
    await fixture.whenStable();
    fixture.detectChanges();
    const element = fixture.nativeElement as HTMLElement;
    const unit = element.querySelector<HTMLSelectElement>('select');
    const first = element.querySelector<HTMLInputElement>('#sla-first-response');
    if (!unit || !first) throw new Error('SLA controls should render');
    unit.value = 'hours';
    unit.dispatchEvent(new Event('change'));
    first.value = '0.5';
    first.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    expect(element.textContent).not.toContain('Enter a target from 1 minute');
    first.value = '721';
    first.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    expect(element.textContent).toContain('Enter a target from 1 minute through 720 hours.');
  });

  it('keeps partial numeric input invalid and blocks saving it', async () => {
    const fixture = mount();
    await fixture.whenStable();
    fixture.detectChanges();
    const element = fixture.nativeElement as HTMLElement;
    const first = element.querySelector<HTMLInputElement>('#sla-first-response');
    if (!first) throw new Error('first response target should render');
    first.value = '';
    Object.defineProperty(first, 'validity', { value: { badInput: true }, configurable: true });
    first.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    expect(element.textContent).toContain(
      'Enter a value that converts to a whole number of seconds.',
    );
    expect(
      Array.from(element.querySelectorAll('button')).find((button) =>
        button.textContent?.includes('Save changes'),
      )?.disabled,
    ).toBe(true);
    const unit = element.querySelector<HTMLSelectElement>('select');
    if (!unit) throw new Error('first response unit should render');
    unit.value = 'hours';
    unit.dispatchEvent(new Event('change'));
    fixture.detectChanges();
    expect(element.textContent).toContain(
      'Enter a value that converts to a whole number of seconds.',
    );
    expect(api.update).not.toHaveBeenCalled();
  });

  it('accepts stored whole seconds despite minute conversion noise but rejects real fractions', async () => {
    api.get.mockReturnValue(of({ data: { ...settings, first_response_target_seconds: 123 } }));
    const fixture = mount();
    await fixture.whenStable();
    fixture.detectChanges();
    const element = fixture.nativeElement as HTMLElement;
    const first = element.querySelector<HTMLInputElement>('#sla-first-response');
    if (!first) throw new Error('first response target should render');
    expect(first.value).toBe('2.05');
    expect(element.textContent).not.toContain(
      'Enter a value that converts to a whole number of seconds.',
    );

    first.value = '2.051';
    first.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    expect(element.textContent).toContain(
      'Enter a value that converts to a whole number of seconds.',
    );

    first.value = '2.05';
    first.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    const unit = element.querySelector<HTMLSelectElement>('select');
    if (!unit) throw new Error('first response unit should render');
    unit.value = 'hours';
    unit.dispatchEvent(new Event('change'));
    fixture.detectChanges();
    expect(element.textContent).not.toContain(
      'Enter a value that converts to a whole number of seconds.',
    );
  });

  it('renders settings as read-only without settings.manage', async () => {
    const fixture = mount([]);
    await fixture.whenStable();
    fixture.detectChanges();
    const element = fixture.nativeElement as HTMLElement;
    expect(element.textContent).toContain('read-only access');
    expect(element.querySelector<HTMLInputElement>('#sla-first-response')?.disabled).toBe(true);
    expect(
      Array.from(element.querySelectorAll('button')).some((button) =>
        button.textContent?.includes('Save changes'),
      ),
    ).toBe(false);
  });

  it('shows a failed save with its request reference and keeps the draft', async () => {
    api.update.mockReturnValue(
      throwError(() => ({ status: 503, code: 'service_unavailable', requestId: 'sla-save-3' })),
    );
    const fixture = mount();
    await fixture.whenStable();
    fixture.detectChanges();
    const element = fixture.nativeElement as HTMLElement;
    const first = element.querySelector<HTMLInputElement>('#sla-first-response');
    if (!first) throw new Error('first response target should render');
    first.value = '30';
    first.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    Array.from(element.querySelectorAll('button'))
      .find((button) => button.textContent?.includes('Save changes'))
      ?.click();
    fixture.detectChanges();
    expect(element.textContent).toContain('slasave3');
    expect(first.value).toBe('30');
  });
});
