import { provideZonelessChangeDetection } from '@angular/core';
import { ComponentFixture, TestBed } from '@angular/core/testing';
import { provideTaiga } from '@taiga-ui/core';
import { of, Subject, throwError } from 'rxjs';
import { ApiError } from '../../../core/api/api.models';
import { Permission } from '../../../core/authz/permissions';
import { PermissionsService } from '../../../core/authz/permissions.service';
import { shortReference } from '../../../core/errors/request-reference';
import { AiCostsApiService, AiCostReport, ModelPrice } from './ai-costs-api.service';
import { parseUtcDateTimeInput, usdPerMillionToMicroUsd } from './ai-costs.component';
import { AiCostsComponent } from './ai-costs.component';

const EMPTY_REPORT: AiCostReport = {
  range: { from: '2026-01-01', to: '2026-01-30' },
  grouping: 'day',
  limit: 500,
  truncated: false,
  data: [],
  generated_at: '2026-01-31T00:00:00Z',
};

const CREATED_PRICE: ModelPrice = {
  id: 'price-created',
  provider: 'openai',
  model: 'gpt-example',
  currency: 'USD',
  input_micro_usd_per_million: 12_345_678,
  output_micro_usd_per_million: 1,
  cached_input_micro_usd_per_million: null,
  cache_write_micro_usd_per_million: null,
  effective_from: '2026-02-03T04:05:00Z',
  created_by: 'admin',
  created_at: '2026-02-03T04:06:00Z',
};

const REPORT_ROW = {
  tenant_id: 'tenant-1',
  tenant_name: 'Acme',
  tenant_slug: 'acme',
  provider: 'openai',
  model: 'gpt-stale',
  period_start: '2026-01-01',
  credential_scope: 'tenant',
  currency: 'USD',
  cost_micros: 1,
  input_tokens: 1,
  output_tokens: 1,
  cached_read_tokens: 0,
  cache_write_tokens: 0,
  priced_calls: 1,
  unknown_model_calls: 0,
  not_computed_calls: 0,
  no_tokens_calls: 0,
} as AiCostReport['data'][number];

function setupComponent(
  permissions: Permission[] = ['platform.admin', 'platform.analytics.view'],
  overrides: {
    listPrices?: ReturnType<typeof vi.fn>;
    getReport?: ReturnType<typeof vi.fn>;
    createPrice?: ReturnType<typeof vi.fn>;
  } = {},
) {
  const api = {
    listPrices: overrides.listPrices ?? vi.fn().mockReturnValue(of({ data: { data: [] } })),
    getReport: overrides.getReport ?? vi.fn().mockReturnValue(of({ data: EMPTY_REPORT })),
    createPrice: overrides.createPrice ?? vi.fn().mockReturnValue(of({ data: CREATED_PRICE })),
  };
  const permissionService = {
    has: vi.fn((permission: Permission) => permissions.includes(permission)),
  };
  TestBed.configureTestingModule({
    imports: [AiCostsComponent],
    providers: [
      provideTaiga(),
      provideZonelessChangeDetection(),
      { provide: AiCostsApiService, useValue: api },
      { provide: PermissionsService, useValue: permissionService },
    ],
  });
  const fixture = TestBed.createComponent(AiCostsComponent);
  fixture.detectChanges();
  return { api, fixture };
}

async function fill(fixture: ComponentFixture<AiCostsComponent>, id: string, value: string) {
  const input = fixture.nativeElement.querySelector(`#${id}`) as HTMLInputElement;
  input.value = value;
  input.dispatchEvent(new Event('input', { bubbles: true }));
  fixture.detectChanges();
  await fixture.whenStable();
  fixture.detectChanges();
}

async function submit(fixture: ComponentFixture<AiCostsComponent>): Promise<void> {
  fixture.nativeElement
    .querySelector('form')
    .dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
  fixture.detectChanges();
  await fixture.whenStable();
  fixture.detectChanges();
}

function expectRequestReference(fixture: ComponentFixture<AiCostsComponent>, requestId: string) {
  expect(fixture.nativeElement.querySelector('[data-testid="reference"]')?.textContent).toBe(
    shortReference(requestId),
  );
}

describe('usdPerMillionToMicroUsd', () => {
  it('converts decimal USD input exactly to integer micro-USD', () => {
    expect(usdPerMillionToMicroUsd('12.345678')).toBe(12_345_678);
    expect(usdPerMillionToMicroUsd('0.000001')).toBe(1);
    expect(usdPerMillionToMicroUsd('25')).toBe(25_000_000);
  });

  it('rejects excess precision, signs, exponent notation, and values outside the server range', () => {
    expect(usdPerMillionToMicroUsd('1.0000001')).toBeNull();
    expect(usdPerMillionToMicroUsd('-1')).toBeNull();
    expect(usdPerMillionToMicroUsd('1e2')).toBeNull();
    expect(usdPerMillionToMicroUsd('1000000.000001')).toBeNull();
  });
});

describe('parseUtcDateTimeInput', () => {
  it('treats the selected wall time as UTC and rejects invalid values', () => {
    expect(parseUtcDateTimeInput('2026-02-03T04:05')).toBe('2026-02-03T04:05:00.000Z');
    expect(parseUtcDateTimeInput('2026-02-30T04:05')).toBeNull();
    expect(parseUtcDateTimeInput('')).toBeNull();
  });
});

describe('AiCostsComponent', () => {
  it('does not request prices without platform.admin', () => {
    const { api } = setupComponent(['platform.analytics.view']);
    expect(api.listPrices).not.toHaveBeenCalled();
    expect(api.getReport).toHaveBeenCalledTimes(1);
  });

  it('defaults the report to the last 30 inclusive UTC dates', () => {
    const { api } = setupComponent(['platform.analytics.view']);
    const [from, to] = api.getReport.mock.calls[0] as [string, string, string];
    const days = (Date.parse(`${to}T00:00:00Z`) - Date.parse(`${from}T00:00:00Z`)) / 86_400_000 + 1;
    expect(days).toBe(30);
  });

  it('defaults the report end date to today in UTC', () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date('2026-04-05T23:30:00Z'));
    const { api } = setupComponent(['platform.analytics.view']);
    const [, to] = api.getReport.mock.calls[0] as [string, string, string];
    expect(to).toBe('2026-04-05');
    vi.useRealTimers();
  });

  it('clears the previous report while a newly selected range is loading', async () => {
    const nextReport = new Subject<{ data: AiCostReport }>();
    const firstReport = { ...EMPTY_REPORT, data: [REPORT_ROW] };
    const getReport = vi
      .fn()
      .mockReturnValueOnce(of({ data: firstReport }))
      .mockReturnValue(nextReport);
    const { fixture } = setupComponent(['platform.analytics.view'], { getReport });
    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('gpt-stale');
    });

    await fill(fixture, 'cost-from', '2026-02-03');
    await fill(fixture, 'cost-to', '2026-02-03');
    (fixture.nativeElement.querySelector('app-button button') as HTMLButtonElement).click();
    fixture.detectChanges();

    expect(fixture.nativeElement.textContent).not.toContain('gpt-stale');
    expect(fixture.nativeElement.textContent).toContain('Loading AI cost analytics');
  });

  it('maps a report validation error through the shared error code mapping', async () => {
    const reportError: ApiError = {
      code: 'validation_failed',
      message: 'hidden validation details',
      status: 422,
      requestId: 'req_report_invalid',
    };
    const { fixture } = setupComponent(['platform.analytics.view'], {
      getReport: vi.fn(() => throwError(() => reportError)),
    });
    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain(
        'The request could not be completed. Check your input and try again.',
      );
      expectRequestReference(fixture, 'req_report_invalid');
    });
    expect(fixture.nativeElement.textContent).not.toContain('The price version is invalid');
    expect(fixture.nativeElement.textContent).not.toContain('hidden validation details');
  });

  it('allows the same date at both inclusive range controls', () => {
    const { api, fixture } = setupComponent(['platform.analytics.view']);
    fill(fixture, 'cost-from', '2026-02-03');
    fill(fixture, 'cost-to', '2026-02-03');
    const apply = fixture.nativeElement.querySelector('app-button button') as HTMLButtonElement;
    apply.click();
    expect(api.getReport).toHaveBeenLastCalledWith('2026-02-03', '2026-02-03', 'day');
  });

  it('shows a catalog loading state and then the empty state only after a successful empty response', async () => {
    const prices = new Subject<{ data: { data: ModelPrice[] } }>();
    const { fixture } = setupComponent(undefined, { listPrices: vi.fn(() => prices) });
    fixture.detectChanges();
    expect(fixture.nativeElement.textContent).toContain('Loading AI price versions');
    expect(fixture.nativeElement.textContent).not.toContain('No price versions yet.');

    prices.next({ data: { data: [] } });
    prices.complete();
    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('No price versions yet.');
    });
  });

  it('keeps the report error and request id separate from a successful price catalog response', async () => {
    const reportError: ApiError = {
      code: 'service_unavailable',
      message: 'hidden backend text',
      status: 503,
      requestId: 'req_report_1',
    };
    const { fixture } = setupComponent(undefined, {
      getReport: vi.fn(() => throwError(() => reportError)),
    });
    await vi.waitFor(() => {
      fixture.detectChanges();
      expectRequestReference(fixture, 'req_report_1');
    });
    expect(fixture.nativeElement.textContent).toContain('No price versions yet.');
    expect(fixture.nativeElement.textContent).not.toContain('hidden backend text');
  });

  it('shows the price-list error and request id without rendering an empty state', async () => {
    const priceError: ApiError = {
      code: 'service_unavailable',
      message: 'hidden catalog error',
      status: 503,
      requestId: 'req_prices_1',
    };
    const { fixture } = setupComponent(undefined, {
      listPrices: vi.fn(() => throwError(() => priceError)),
    });
    await vi.waitFor(() => {
      fixture.detectChanges();
      expectRequestReference(fixture, 'req_prices_1');
    });
    expect(fixture.nativeElement.textContent).not.toContain('No price versions yet.');
    expect(fixture.nativeElement.textContent).not.toContain('hidden catalog error');
  });

  it('sends the selected effective date as UTC and clears the form on success', async () => {
    const { api, fixture } = setupComponent();
    await vi.waitFor(() => expect(api.listPrices).toHaveBeenCalled());
    await fill(fixture, 'price-model', 'gpt-example');
    await fill(fixture, 'price-input', '12.345678');
    await fill(fixture, 'price-output', '0.000001');
    await fill(fixture, 'price-effective', '2026-02-03T04:05');
    await submit(fixture);

    await vi.waitFor(() => expect(api.createPrice).toHaveBeenCalledTimes(1));
    expect(api.createPrice).toHaveBeenCalledWith(
      expect.objectContaining({
        effective_from: '2026-02-03T04:05:00.000Z',
      }),
    );
    await vi.waitFor(() => {
      fixture.detectChanges();
      expect((fixture.nativeElement.querySelector('#price-model') as HTMLInputElement).value).toBe(
        '',
      );
    });
  });

  it('rejects an invalid effective date without sending a price request', async () => {
    const { api, fixture } = setupComponent();
    await fill(fixture, 'price-model', 'gpt-example');
    await fill(fixture, 'price-input', '12.345678');
    await fill(fixture, 'price-output', '0.000001');
    await fill(fixture, 'price-effective', '');
    await submit(fixture);
    expect(api.createPrice).not.toHaveBeenCalled();
    expect(fixture.nativeElement.textContent).toContain(
      'Enter a valid effective date and time in UTC.',
    );
  });

  it.each([
    [409, 'conflict', 'req_conflict_1', 'A price version already exists'],
    [422, 'validation_failed', 'req_invalid_1', 'The price version is invalid'],
  ])('shows the server %s price error and request id', async (status, code, requestId, message) => {
    const apiError: ApiError = {
      status,
      code,
      requestId,
      message: 'hidden server text',
    };
    const { fixture } = setupComponent(undefined, {
      createPrice: vi.fn(() => throwError(() => apiError)),
    });
    await fixture.whenStable();
    await fill(fixture, 'price-model', 'gpt-example');
    await fill(fixture, 'price-input', '12.345678');
    await fill(fixture, 'price-output', '0.000001');
    await fill(fixture, 'price-effective', '2026-02-03T04:05');
    await submit(fixture);

    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain(message);
      expectRequestReference(fixture, requestId);
    });
    expect(fixture.nativeElement.textContent).not.toContain('hidden server text');
  });
});
