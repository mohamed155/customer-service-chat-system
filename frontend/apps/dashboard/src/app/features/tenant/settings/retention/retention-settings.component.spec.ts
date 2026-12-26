import { provideZonelessChangeDetection } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { provideTaiga } from '@taiga-ui/core';
import { of, Subject, throwError } from 'rxjs';
import { PermissionsService } from '../../../../core/authz/permissions.service';
import { RetentionApiService } from '../../../../core/api/retention-api.service';
import { RetentionSettingsComponent } from './retention-settings.component';
import {
  provideTenantStore,
  tenantStore,
  testTenant,
} from '../../../../core/state/testing/tenant-store.testing';

describe('RetentionSettingsComponent', () => {
  const policy = {
    availableCategories: ['conversations_messages', 'ai_logs'],
    policies: [
      {
        category: 'conversations_messages',
        enabled: false,
        periodDays: null,
        effectiveAt: null,
        pendingChange: null,
      },
      {
        category: 'ai_logs',
        enabled: true,
        periodDays: 90,
        effectiveAt: null,
        pendingChange: null,
      },
    ],
  };
  const runs = { items: [], nextCursor: null };
  let api: {
    getPolicy: ReturnType<typeof vi.fn>;
    replacePolicy: ReturnType<typeof vi.fn>;
    cancelPending: ReturnType<typeof vi.fn>;
    runs: ReturnType<typeof vi.fn>;
    setHold: ReturnType<typeof vi.fn>;
  };

  beforeEach(() => {
    api = {
      getPolicy: vi.fn(() => of({ data: policy })),
      replacePolicy: vi.fn((policies) => of({ data: { ...policy, policies } })),
      cancelPending: vi.fn(() => of({ data: null })),
      runs: vi.fn(() => of({ data: runs })),
      setHold: vi.fn((_type, id, held) =>
        of({
          data: {
            held,
            subjectId: id,
            subjectType: 'customer',
            changedAt: '2026-01-01T00:00:00Z',
          },
        }),
      ),
    };
  });

  function mount(canManage = true, beforeCreate: () => void = () => undefined) {
    TestBed.configureTestingModule({
      imports: [RetentionSettingsComponent],
      providers: [
        provideTaiga(),
        provideZonelessChangeDetection(),
        provideRouter([]),
        provideTenantStore(),
        { provide: PermissionsService, useValue: { has: () => canManage } },
        { provide: RetentionApiService, useValue: api },
      ],
    });
    beforeCreate();
    const fixture = TestBed.createComponent(RetentionSettingsComponent);
    fixture.detectChanges();
    return fixture;
  }

  it('shows only backend-available categories and defaults unavailable controls away', async () => {
    const fixture = mount();
    await fixture.whenStable();
    fixture.detectChanges();
    const text = (fixture.nativeElement as HTMLElement).textContent ?? '';
    expect(text).toContain('Conversations and messages');
    expect(text).toContain('AI logs');
    expect(text).not.toContain('Attachments');
    expect(text).not.toContain('Inactive customers');
    expect(api.replacePolicy).not.toHaveBeenCalled();
  });

  it('resets tenant-local policy edits and ignores a late policy response after switching tenants', async () => {
    const oldResponse = new Subject<{ data: typeof policy }>();
    api.getPolicy.mockReturnValueOnce(oldResponse).mockReturnValueOnce(
      of({
        data: {
          availableCategories: ['attachments'],
          policies: [
            {
              category: 'attachments',
              enabled: true,
              periodDays: 180,
              effectiveAt: null,
              pendingChange: null,
            },
          ],
        },
      }),
    );
    const fixture = mount(true, () => tenantStore().activate(testTenant('tenant-a')));
    const tenants = tenantStore();
    const instance = fixture.componentInstance as unknown as {
      update(category: 'ai_logs', field: 'days', value: number): void;
      dirty(): boolean;
    };
    instance.update('ai_logs', 'days', 300);
    expect(instance.dirty()).toBe(true);

    tenants.switchTo(testTenant('tenant-b'));
    oldResponse.next({ data: policy });
    await fixture.whenStable();
    fixture.detectChanges();

    expect(api.getPolicy).toHaveBeenCalledTimes(2);
    expect(instance.dirty()).toBe(false);
    expect((fixture.nativeElement as HTMLElement).textContent).toContain('Attachments');
    expect((fixture.nativeElement as HTMLElement).textContent).not.toContain(
      'Conversations and messages',
    );
  });

  it('sends the complete available category set on save', async () => {
    const fixture = mount();
    await fixture.whenStable();
    fixture.detectChanges();
    const element = fixture.nativeElement as HTMLElement;
    const period = element.querySelector<HTMLInputElement>('input[type="number"]');
    if (!period) throw new Error('Enabled category period should render');
    period.value = '120';
    period.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    Array.from(element.querySelectorAll('button'))
      .find((button) => button.textContent?.includes('Save all categories'))
      ?.click();
    expect(api.replacePolicy).toHaveBeenCalledWith([
      { category: 'conversations_messages', enabled: false, periodDays: null },
      { category: 'ai_logs', enabled: true, periodDays: 120 },
    ]);
  });

  it('saves untouched pending values, including pending disable, instead of effective values', async () => {
    const pendingPolicy = {
      ...policy,
      policies: [
        {
          category: 'conversations_messages',
          enabled: true,
          periodDays: 120,
          pendingEnabled: false,
          pendingPeriodDays: null,
          effectiveAt: '2027-01-01T00:00:00Z',
          pendingChange: 'pending-disable',
        },
        {
          category: 'ai_logs',
          enabled: false,
          periodDays: null,
          pendingEnabled: true,
          pendingPeriodDays: 180,
          effectiveAt: '2027-01-01T00:00:00Z',
          pendingChange: 'pending-enable',
        },
      ],
    };
    api.getPolicy.mockReturnValue(of({ data: pendingPolicy }));
    const fixture = mount();
    await fixture.whenStable();
    const instance = fixture.componentInstance as unknown as {
      update(category: 'conversations_messages', field: 'days', value: number): void;
      save(): void;
    };
    instance.update('conversations_messages', 'days', 365);
    instance.save();

    expect(api.replacePolicy).toHaveBeenCalledWith([
      { category: 'conversations_messages', enabled: false, periodDays: null },
      { category: 'ai_logs', enabled: true, periodDays: 180 },
    ]);
    expect((fixture.nativeElement as HTMLElement).textContent).toContain('Effective:');
    expect((fixture.nativeElement as HTMLElement).textContent).toContain('Pending:');
  });

  it('preserves other category drafts when cancelling a pending change and clears the cancel error', async () => {
    const pendingPolicy = {
      ...policy,
      policies: [
        {
          category: 'conversations_messages',
          enabled: false,
          periodDays: null,
          pendingChange: null,
          effectiveAt: null,
        },
        {
          category: 'ai_logs',
          enabled: true,
          periodDays: 90,
          pendingEnabled: false,
          pendingPeriodDays: null,
          effectiveAt: '2027-01-01T00:00:00Z',
          pendingChange: 'pending-disable',
        },
      ],
    };
    api.getPolicy.mockReturnValueOnce(of({ data: pendingPolicy })).mockReturnValueOnce(
      of({
        data: {
          ...pendingPolicy,
          policies: [
            pendingPolicy.policies[0],
            {
              category: 'ai_logs',
              enabled: true,
              periodDays: 90,
              pendingChange: null,
              effectiveAt: null,
            },
          ],
        },
      }),
    );
    const cancelRequest = new Subject<{ data: null }>();
    api.cancelPending.mockReturnValue(cancelRequest);
    const fixture = mount();
    await fixture.whenStable();
    const instance = fixture.componentInstance as unknown as {
      update(category: 'conversations_messages', field: 'days', value: number): void;
      cancel(changeId: string): void;
      values(): Record<string, { enabled: boolean; days: number }>;
      dirty(): boolean;
      saveError: { set(value: unknown): void; (): unknown };
    };
    instance.update('conversations_messages', 'days', 240);
    instance.saveError.set({ code: 'conflict', status: 409, message: 'conflict' });
    instance.cancel('pending-disable');

    expect(instance.saveError()).toBeNull();
    cancelRequest.next({ data: null });

    expect(instance.values()['conversations_messages'].days).toBe(240);
    expect(instance.values()['ai_logs']).toEqual({ enabled: true, days: 90 });
    expect(instance.dirty()).toBe(true);
    expect(instance.saveError()).toBeNull();
  });

  it('disables all hold subject controls while the hold request is pending', async () => {
    const request = new Subject<{ data: { held: boolean; changedAt: string } }>();
    api.setHold.mockReturnValue(request);
    const fixture = mount();
    await fixture.whenStable();
    const element = fixture.nativeElement as HTMLElement;
    const id = element.querySelector<HTMLInputElement>('#retention-hold-id')!;
    const type = element.querySelector<HTMLSelectElement>('#retention-hold-type')!;
    const state = element.querySelector<HTMLSelectElement>('#retention-hold-state')!;
    id.value = 'subject-1';
    id.dispatchEvent(new Event('input'));
    state.value = 'held';
    state.dispatchEvent(new Event('change'));
    fixture.detectChanges();
    Array.from(element.querySelectorAll('button'))
      .find((button) => button.textContent?.includes('Apply hold change'))
      ?.click();
    fixture.detectChanges();

    expect(id.disabled).toBe(true);
    expect(type.disabled).toBe(true);
    expect(state.disabled).toBe(true);
    request.next({ data: { held: true, changedAt: '2026-01-01T00:00:00Z' } });
  });

  it('keeps controls read only without settings.manage', async () => {
    const fixture = mount(false);
    await fixture.whenStable();
    fixture.detectChanges();
    const element = fixture.nativeElement as HTMLElement;
    expect(element.textContent).toContain('need settings.manage permission');
    expect(element.querySelector<HTMLInputElement>('input[type="checkbox"]')).toBeNull();
    expect(api.getPolicy).not.toHaveBeenCalled();
    expect(api.replacePolicy).not.toHaveBeenCalled();
  });

  it('renders a safe translated attachment deletion conflict for hold changes', async () => {
    api.setHold.mockReturnValue(
      throwError(() => ({
        status: 409,
        code: 'attachment_deletion_in_progress',
        message: 'internal',
        requestId: 'hold-1',
      })),
    );
    const fixture = mount();
    await fixture.whenStable();
    fixture.detectChanges();
    const element = fixture.nativeElement as HTMLElement;
    const id = element.querySelector<HTMLInputElement>('#retention-hold-id');
    if (!id) throw new Error('Hold subject ID control should render');
    id.value = 'subject-1';
    id.dispatchEvent(new Event('input'));
    const state = element.querySelector<HTMLSelectElement>('#retention-hold-state');
    if (!state) throw new Error('Hold state control should render');
    state.value = 'held';
    state.dispatchEvent(new Event('change'));
    fixture.detectChanges();
    Array.from(element.querySelectorAll('button'))
      .find((button) => button.textContent?.includes('Apply hold change'))
      ?.click();
    fixture.detectChanges();
    expect(element.textContent).toContain('Retry the hold change after that operation finishes.');
    expect(element.textContent).not.toContain('internal');
  });

  it('renders an empty run history state', async () => {
    const fixture = mount();
    await fixture.whenStable();
    fixture.detectChanges();
    expect((fixture.nativeElement as HTMLElement).textContent).toContain(
      'No retention runs have been recorded.',
    );
  });

  it('shows and cancels a pending policy change', async () => {
    api.getPolicy.mockReturnValue(
      of({
        data: {
          ...policy,
          policies: [
            {
              category: 'conversations_messages',
              enabled: false,
              periodDays: null,
              effectiveAt: null,
              pendingChange: null,
            },
            {
              category: 'ai_logs',
              enabled: true,
              periodDays: 90,
              effectiveAt: '2027-01-01T00:00:00Z',
              pendingChange: 'pending-1',
            },
          ],
        },
      }),
    );
    const fixture = mount();
    await fixture.whenStable();
    fixture.detectChanges();
    const element = fixture.nativeElement as HTMLElement;
    expect(element.textContent).toContain('A policy change is pending and takes effect');
    Array.from(element.querySelectorAll('button'))
      .find((button) => button.textContent?.includes('Cancel pending change'))
      ?.click();
    expect(api.cancelPending).toHaveBeenCalledWith('pending-1');
  });

  it('sets and clears holds only after an explicit requested state', async () => {
    const fixture = mount();
    await fixture.whenStable();
    fixture.detectChanges();
    const element = fixture.nativeElement as HTMLElement;
    const id = element.querySelector<HTMLInputElement>('#retention-hold-id');
    const state = element.querySelector<HTMLSelectElement>('#retention-hold-state');
    if (!id || !state) throw new Error('Hold controls should render');
    id.value = 'subject-1';
    id.dispatchEvent(new Event('input'));
    state.value = 'held';
    state.dispatchEvent(new Event('change'));
    fixture.detectChanges();
    Array.from(element.querySelectorAll('button'))
      .find((button) => button.textContent?.includes('Apply hold change'))
      ?.click();
    state.value = 'clear';
    state.dispatchEvent(new Event('change'));
    fixture.detectChanges();
    Array.from(element.querySelectorAll('button'))
      .find((button) => button.textContent?.includes('Apply hold change'))
      ?.click();
    expect(api.setHold).toHaveBeenNthCalledWith(1, 'customers', 'subject-1', true, '');
    expect(api.setHold).toHaveBeenNthCalledWith(2, 'customers', 'subject-1', false, '');
  });

  it('loads the next run-history page with its opaque cursor', async () => {
    const run = {
      id: 'run-1',
      category: 'ai_logs',
      cutoff: '2026-01-01T00:00:00Z',
      startedAt: '2026-01-02T00:00:00Z',
      completedAt: null,
      status: 'completed',
      scanned: 1,
      deleted: 0,
      anonymized: 1,
      skipped: 0,
      failed: 0,
    };
    api.runs
      .mockReturnValueOnce(of({ data: { items: [run], nextCursor: 'opaque-cursor' } }))
      .mockReturnValueOnce(
        of({ data: { items: [{ ...run, id: 'run-2', scanned: 3 }], nextCursor: null } }),
      );
    const fixture = mount();
    await fixture.whenStable();
    fixture.detectChanges();
    const element = fixture.nativeElement as HTMLElement;
    Array.from(element.querySelectorAll('button'))
      .find((button) => button.textContent?.includes('Load more runs'))
      ?.click();
    expect(api.runs).toHaveBeenNthCalledWith(2, 'opaque-cursor');
    fixture.detectChanges();
    expect(element.textContent).toContain(
      'Scanned 3; deleted 0; anonymized 1; skipped 0; failed 0',
    );
  });

  it('shows a safe policy-load error and retry control', async () => {
    api.getPolicy.mockReturnValue(
      throwError(() => ({ status: 503, code: 'service_unavailable', message: 'internal detail' })),
    );
    const fixture = mount();
    await fixture.whenStable();
    fixture.detectChanges();
    const element = fixture.nativeElement as HTMLElement;
    expect(element.textContent).toContain('The service is temporarily unavailable.');
    expect(element.textContent).not.toContain('internal detail');
    expect(element.textContent).toContain('Try again');
  });

  it('shows and retries a failed next history page without exposing backend detail', async () => {
    const run = {
      id: 'run-1',
      category: 'ai_logs',
      cutoff: '2026-01-01T00:00:00Z',
      startedAt: '2026-01-02T00:00:00Z',
      completedAt: null,
      status: 'completed',
      scanned: 1,
      deleted: 0,
      anonymized: 1,
      skipped: 0,
      failed: 0,
    };
    api.runs
      .mockReturnValueOnce(of({ data: { items: [run], nextCursor: 'opaque-cursor' } }))
      .mockReturnValueOnce(
        throwError(() => ({ status: 503, code: 'service_unavailable', message: 'private detail' })),
      )
      .mockReturnValueOnce(of({ data: { items: [run], nextCursor: null } }));
    const fixture = mount();
    await fixture.whenStable();
    fixture.detectChanges();
    const element = fixture.nativeElement as HTMLElement;
    Array.from(element.querySelectorAll('button'))
      .find((button) => button.textContent?.includes('Load more runs'))
      ?.click();
    fixture.detectChanges();
    expect(element.textContent).toContain('The service is temporarily unavailable.');
    expect(element.textContent).not.toContain('private detail');
    Array.from(element.querySelectorAll('button'))
      .find((button) => button.textContent?.includes('Try again'))
      ?.click();
    expect(api.runs).toHaveBeenCalledTimes(3);
    fixture.detectChanges();
    expect(element.textContent).toContain(
      'Scanned 1; deleted 0; anonymized 1; skipped 0; failed 0',
    );
  });

  it('shows request references for initial and next-page run-history failures', async () => {
    const run = {
      id: 'run-1',
      category: 'ai_logs',
      cutoff: '2026-01-01T00:00:00Z',
      startedAt: '2026-01-02T00:00:00Z',
      completedAt: null,
      status: 'completed',
      scanned: 1,
      deleted: 0,
      anonymized: 1,
      skipped: 0,
      failed: 0,
    };
    api.runs
      .mockReturnValueOnce(
        throwError(() => ({ status: 503, code: 'service_unavailable', requestId: 'req-initial' })),
      )
      .mockReturnValueOnce(of({ data: { items: [run], nextCursor: 'cursor' } }))
      .mockReturnValueOnce(
        throwError(() => ({ status: 503, code: 'service_unavailable', requestId: 'req-next' })),
      );
    const fixture = mount();
    await fixture.whenStable();
    fixture.detectChanges();
    const element = fixture.nativeElement as HTMLElement;
    expect(element.querySelector('[data-testid="reference"]')?.textContent).toContain('qinitial');
    Array.from(element.querySelectorAll('button'))
      .find((button) => button.textContent?.includes('Try again'))
      ?.click();
    fixture.detectChanges();
    Array.from(element.querySelectorAll('button'))
      .find((button) => button.textContent?.includes('Load more runs'))
      ?.click();
    fixture.detectChanges();
    expect(element.querySelectorAll('[data-testid="reference"]')).toHaveLength(1);
  });
});
