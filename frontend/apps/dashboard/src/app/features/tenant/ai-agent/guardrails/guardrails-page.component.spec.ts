import { provideZonelessChangeDetection } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { provideTaiga } from '@taiga-ui/core';
import { of, throwError } from 'rxjs';
import { PermissionsService } from '../../../../core/authz/permissions.service';
import { GuardrailSettings } from '../../../../core/api/ai-agent.models';
import { GuardrailsApiService } from './guardrails-api.service';
import { GuardrailsPageComponent } from './guardrails-page.component';
import { GuardrailsStore } from './guardrails.store';

describe('GuardrailsPageComponent', () => {
  const settings: GuardrailSettings = {
    outputPersonalData: 'redact',
    outputLinks: 'off',
    linkAllowlist: [],
    maskProviderInput: false,
    abuseAction: 'off',
    abuseTerms: [],
    version: 2,
  };
  const api = { get: vi.fn(), update: vi.fn() };
  const permissions = { has: vi.fn() };

  beforeEach(() => {
    vi.resetAllMocks();
    api.get.mockReturnValue(of({ data: settings }));
    api.update.mockReturnValue(of({ data: { ...settings, version: 3 } }));
    permissions.has.mockReturnValue(true);
  });

  function createFixture() {
    TestBed.configureTestingModule({
      imports: [GuardrailsPageComponent],
      providers: [
        provideRouter([]),
        provideTaiga(),
        provideZonelessChangeDetection(),
        { provide: GuardrailsApiService, useValue: api },
        { provide: PermissionsService, useValue: permissions },
      ],
    });
    const fixture = TestBed.createComponent(GuardrailsPageComponent);
    fixture.detectChanges();
    TestBed.flushEffects();
    fixture.detectChanges();
    return fixture;
  }

  it('shows the form read-only and omits the save button without manage permission', () => {
    permissions.has.mockImplementation((permission: string) => permission !== 'ai_agent.manage');
    const fixture = createFixture();

    expect(fixture.nativeElement.textContent).toContain('view these settings');
    expect(fixture.nativeElement.querySelector('select, textarea, input')).toBeNull();
    expect(
      Array.from((fixture.nativeElement as HTMLElement).querySelectorAll('button')).some((button) =>
        button.textContent?.includes('Save settings'),
      ),
    ).toBe(false);
  });

  it('shows a retry action after a load failure and retries the request', () => {
    api.get
      .mockReturnValueOnce(
        throwError(() => ({ status: 503, code: 'service_unavailable', requestId: 'guard-ref-1' })),
      )
      .mockReturnValueOnce(of({ data: settings }));
    const fixture = createFixture();

    expect(fixture.nativeElement.textContent).toContain('Try again');
    const retry = fixture.nativeElement.querySelector('app-button button') as HTMLButtonElement;
    retry.click();
    fixture.detectChanges();

    expect(api.get).toHaveBeenCalledTimes(2);
    expect(fixture.nativeElement.querySelector('textarea')).toBeTruthy();
  });

  it('shows a localized validation message from a rejected save', () => {
    api.update.mockReturnValue(
      throwError(() => ({
        status: 422,
        code: 'unprocessable_entity',
        requestId: 'req_0197f2b4-53a1-7cc3-9d2e-1a2b3c4d5e6f',
      })),
    );
    const fixture = createFixture();
    const store = fixture.debugElement.injector.get(GuardrailsStore);
    store.setAbuseTermsText('x');
    store.save();
    fixture.detectChanges();

    expect(fixture.nativeElement.textContent).toContain('The server rejected these settings');
    expect(fixture.nativeElement.querySelector('[data-testid="reference"]')?.textContent).toBe(
      '3c4d5e6f',
    );
  });

  it('shows and reloads after a version conflict', () => {
    api.update.mockReturnValue(
      throwError(() => ({ status: 409, code: 'conflict', requestId: 'guard-ref-3' })),
    );
    const fixture = createFixture();
    const store = fixture.debugElement.injector.get(GuardrailsStore);
    store.setOutputLinks('block');
    store.save();
    fixture.detectChanges();

    expect(fixture.nativeElement.textContent).toContain('changed since you loaded them');
    const reload = Array.from(
      (fixture.nativeElement as HTMLElement).querySelectorAll('button'),
    ).find((button) => button.textContent?.includes('Reload')) as HTMLButtonElement;
    reload.click();
    fixture.detectChanges();
    expect(api.get).toHaveBeenCalledTimes(2);
  });
});
