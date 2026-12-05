import { provideTranslocoScope } from '@jsverse/transloco';
import { provideZonelessChangeDetection, signal, WritableSignal } from '@angular/core';
import { ComponentFixture, TestBed } from '@angular/core/testing';
import { provideTaiga } from '@taiga-ui/core';
import { provideRouter } from '@angular/router';
import { APP_CONFIG } from '../../../core/config/app-config';
import { PermissionsService } from '../../../core/authz/permissions.service';
import { PlatformOverviewComponent } from './platform-overview.component';
import { PlatformOverviewStore } from './platform-overview.store';

describe('PlatformOverviewComponent', () => {
  let fixture: ComponentFixture<PlatformOverviewComponent>;
  let permissions: { has: ReturnType<typeof vi.fn> };
  let storeMock: {
    summary: ReturnType<typeof vi.fn>;
    loading: ReturnType<typeof vi.fn>;
    rangeInvalid: ReturnType<typeof vi.fn>;
    error: ReturnType<typeof vi.fn>;
    from: ReturnType<typeof vi.fn>;
    to: ReturnType<typeof vi.fn>;
    load: ReturnType<typeof vi.fn>;
    setRange: ReturnType<typeof vi.fn>;
  };

  const populatedSummary = {
    range: { from: '2026-06-26', to: '2026-07-26' },
    tenants: { total: 42, active: 30, suspended: 10, createdInRange: 5 },
    activeConversations: 18,
    aiUsage: {
      totalCalls: 1500,
      successfulCalls: 1400,
      failedCalls: 100,
      inputTokens: 50000,
      outputTokens: 100000,
    },
    generatedAt: '2026-07-26T12:00:00Z',
  };

  let summaryValue: WritableSignal<typeof populatedSummary | null>;

  const zeroSummary = {
    range: { from: '2026-06-26', to: '2026-07-26' },
    tenants: { total: 0, active: 0, suspended: 0, createdInRange: 0 },
    activeConversations: 0,
    aiUsage: { totalCalls: 0, successfulCalls: 0, failedCalls: 0, inputTokens: 0, outputTokens: 0 },
    generatedAt: '2026-07-26T12:00:00Z',
  };

  async function setup(overrides?: {
    summary?: typeof populatedSummary | null;
    failed?: boolean;
    loading?: boolean;
    rangeInvalid?: boolean;
    hasDiagnostics?: boolean;
  }) {
    permissions = { has: vi.fn() };
    summaryValue = signal(overrides?.summary === undefined ? populatedSummary : overrides.summary);
    storeMock = {
      summary: vi.fn(() => summaryValue()),
      loading: vi.fn(() => overrides?.loading ?? false),
      rangeInvalid: vi.fn(() => overrides?.rangeInvalid ?? false),
      error: vi.fn(() => (overrides?.failed ? { code: 'unknown_error', requestId: null } : null)),
      from: vi.fn(() => null),
      to: vi.fn(() => null),
      load: vi.fn(),
      setRange: vi.fn(),
    };

    permissions.has.mockImplementation((perm: string) => {
      if (perm === 'platform.diagnostics.view') {
        return overrides?.hasDiagnostics ?? false;
      }
      return false;
    });

    TestBed.configureTestingModule({
      imports: [PlatformOverviewComponent],
      providers: [
        provideTaiga(),
        provideZonelessChangeDetection(),
        provideRouter([]),
        { provide: APP_CONFIG, useValue: { apiBaseUrl: '/api/v1' } },
        { provide: PermissionsService, useValue: permissions },
      ],
    })
      .overrideComponent(PlatformOverviewComponent, {
        set: {
          providers: [
            { provide: PlatformOverviewStore, useValue: storeMock },
            provideTranslocoScope('platform'),
          ],
        },
      })
      .compileComponents();

    fixture = TestBed.createComponent(PlatformOverviewComponent);
    fixture.detectChanges();
  }

  it('shows labelled date controls while the first request is loading', async () => {
    await setup({ summary: null, loading: true });
    const inputs = (fixture.nativeElement as HTMLElement).querySelectorAll('input[type="date"]');
    expect(inputs).toHaveLength(2);
    expect(inputs[0].getAttribute('aria-label')).toBeTruthy();
    expect(inputs[1].getAttribute('aria-label')).toBeTruthy();
  });

  it.each([
    { field: 'To', index: 1, values: ['', '2026-07-15'] },
    { field: 'From', index: 0, values: ['2026-07-01', ''] },
  ])(
    'preserves the chosen $field date when the first summary arrives',
    async ({ index, values }) => {
      await setup({ summary: null, loading: true });
      const inputs = (fixture.nativeElement as HTMLElement).querySelectorAll<HTMLInputElement>(
        'input[type="date"]',
      );
      inputs[index].value = values[index];
      inputs[index].dispatchEvent(new Event('input', { bubbles: true }));
      await fixture.whenStable();
      summaryValue.set(populatedSummary);
      await fixture.whenStable();
      expect(inputs[0].value).toBe(values[0]);
      expect(inputs[1].value).toBe(values[1]);
    },
  );

  it('seeds both dates from the first summary when neither was selected', async () => {
    await setup({ summary: null, loading: true });
    summaryValue.set(populatedSummary);
    await fixture.whenStable();
    const inputs = (fixture.nativeElement as HTMLElement).querySelectorAll<HTMLInputElement>(
      'input[type="date"]',
    );
    expect(inputs[0].value).toBe(populatedSummary.range.from);
    expect(inputs[1].value).toBe(populatedSummary.range.to);
  });

  it('announces an invalid date range', async () => {
    await setup({ rangeInvalid: true });
    const alert = (fixture.nativeElement as HTMLElement).querySelector('[role="alert"]');
    expect(alert?.textContent).toContain('From date must be on or before To date');
  });

  it('shows date controls and retries after an initial failure', async () => {
    await setup({ summary: null, failed: true });
    const element = fixture.nativeElement as HTMLElement;
    expect(element.querySelectorAll('input[type="date"]')).toHaveLength(2);
    const retry = Array.from(element.querySelectorAll('button')).find((button) =>
      button.textContent?.includes('Try again'),
    );
    expect(retry).toBeDefined();
    retry?.click();
    expect(storeMock.load).toHaveBeenCalledWith({ from: undefined, to: undefined });
  });

  it('renders tenant total and AI sub-texts from a populated summary', async () => {
    await setup();
    const text = fixture.nativeElement.textContent;
    expect(text).toContain('42');
    expect(text).toContain('30 active');
    expect(text).toContain('10 suspended');
    expect(text).toContain('5 created in range');
    expect(text).toContain('1,400 success');
    expect(text).toContain('100 failed');
  });

  it('shows the "No data yet" empty state when every figure is zero', async () => {
    await setup({ summary: zeroSummary });
    expect(fixture.nativeElement.textContent).toContain('No data yet');
  });

  it('hides System Health link when permission is denied', async () => {
    await setup({ hasDiagnostics: false });
    expect(fixture.nativeElement.textContent).not.toContain('System Health');
  });

  it('shows System Health link when permission is granted', async () => {
    await setup({ hasDiagnostics: true });
    expect(fixture.nativeElement.textContent).toContain('System Health');
  });
});
