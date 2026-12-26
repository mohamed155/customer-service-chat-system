import { ChangeDetectionStrategy, Component, computed, inject, signal } from '@angular/core';
import { Subscription } from 'rxjs';
import { TranslocoPipe, provideTranslocoScope } from '@jsverse/transloco';
import { ApiError } from '../../../../core/api/api.models';
import {
  RetentionApiService,
  RetentionPolicy,
  RetentionPolicyInput,
  RetentionRun,
} from '../../../../core/api/retention-api.service';
import { PermissionsService } from '../../../../core/authz/permissions.service';
import { errorMessageKey } from '../../../../core/errors/error-message';
import { LocaleDatePipe } from '../../../../core/i18n/format';
import { marker } from '../../../../core/i18n/marker';
import { ErrorReferenceComponent } from '../../../../shared/components/error-reference/error-reference.component';
import { InlineAlertComponent } from '../../../../shared/components/inline-alert/inline-alert.component';
import { ButtonComponent } from '../../../../shared/components/button/button.component';
import { DashboardCardComponent } from '../../../../shared/components/dashboard-card/dashboard-card.component';
import { PageContainerComponent } from '../../../../layout/page-container/page-container.component';
import { PageHeaderComponent } from '../../../../layout/page-header/page-header.component';
import { onTenantChange } from '../../../../core/state/tenant-scope';

const CATEGORY_KEYS = {
  conversations_messages: marker('settings.retention.categories.conversationsMessages'),
  attachments: marker('settings.retention.categories.attachments'),
  ai_logs: marker('settings.retention.categories.aiLogs'),
  inactive_customers: marker('settings.retention.categories.inactiveCustomers'),
} as const;
type Category = keyof typeof CATEGORY_KEYS;
type HoldType = 'customers' | 'conversations';

@Component({
  selector: 'app-retention-settings',
  imports: [
    ButtonComponent,
    DashboardCardComponent,
    ErrorReferenceComponent,
    InlineAlertComponent,
    LocaleDatePipe,
    PageContainerComponent,
    PageHeaderComponent,
    TranslocoPipe,
  ],
  providers: [provideTranslocoScope('settings')],
  templateUrl: './retention-settings.component.html',
  styles: [
    `
      .grid {
        display: grid;
        gap: var(--app-space-4);
      }
      .policy {
        display: grid;
        grid-template-columns: minmax(12rem, 1fr) minmax(8rem, 12rem);
        gap: var(--app-space-3);
        align-items: center;
        padding-block: var(--app-space-3);
        border-bottom: 1px solid var(--app-border);
      }
      .policy:last-child {
        border-bottom: 0;
      }
      .policy-copy {
        display: grid;
        gap: var(--app-space-1);
      }
      .policy-copy small,
      .muted {
        color: var(--app-text-3);
      }
      .policy-controls {
        display: flex;
        align-items: center;
        gap: var(--app-space-2);
      }
      input,
      select {
        min-height: 44px;
        min-width: 0;
        padding-inline: var(--app-space-3);
        border: 1px solid var(--app-border);
        border-radius: var(--app-radius-md);
        background: var(--app-panel);
        color: var(--app-text);
      }
      input[type='number'] {
        inline-size: 7rem;
      }
      .warning {
        border-inline-start: 4px solid var(--app-amber-text);
        padding: var(--app-space-3);
        background: var(--app-panel-2);
      }
      .rows {
        display: grid;
        gap: var(--app-space-3);
      }
      .run {
        display: grid;
        grid-template-columns: minmax(10rem, 1fr) repeat(3, auto);
        gap: var(--app-space-3);
        align-items: center;
        padding-block: var(--app-space-2);
        border-bottom: 1px solid var(--app-border);
      }
      .hold-form {
        display: grid;
        grid-template-columns: minmax(12rem, 1fr) minmax(9rem, 12rem) minmax(12rem, 1fr) auto;
        gap: var(--app-space-2);
        align-items: center;
      }
      .actions {
        display: flex;
        flex-wrap: wrap;
        gap: var(--app-space-2);
      }
      @media (max-width: 700px) {
        .policy,
        .run,
        .hold-form {
          grid-template-columns: 1fr;
        }
      }
    `,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class RetentionSettingsComponent {
  private readonly api = inject(RetentionApiService);
  private readonly permissions = inject(PermissionsService);
  protected readonly canManage = computed(() => this.permissions.has('settings.manage'));
  protected readonly policy = signal<RetentionPolicy | null>(null);
  protected readonly loadState = signal<'loading' | 'ready' | 'error' | 'denied'>('loading');
  protected readonly loadError = signal<ApiError | null>(null);
  protected readonly saveError = signal<ApiError | null>(null);
  protected readonly saving = signal(false);
  protected readonly values = signal<Record<Category, { enabled: boolean; days: number }>>({
    conversations_messages: { enabled: false, days: 365 },
    attachments: { enabled: false, days: 365 },
    ai_logs: { enabled: false, days: 365 },
    inactive_customers: { enabled: false, days: 365 },
  });
  protected readonly categories = CATEGORY_KEYS;
  protected readonly visibleCategories = computed(
    () =>
      this.policy()?.availableCategories.filter(
        (category): category is Category => category in CATEGORY_KEYS,
      ) ?? [],
  );
  protected readonly dirty = signal(false);
  protected readonly runs = signal<RetentionRun[]>([]);
  protected readonly nextCursor = signal<string | null>(null);
  protected readonly runsState = signal<'loading' | 'ready' | 'error' | 'denied'>('loading');
  protected readonly runsError = signal<ApiError | null>(null);
  protected readonly holdType = signal<HoldType>('customers');
  protected readonly holdId = signal('');
  protected readonly holdReason = signal('');
  protected readonly holdHeld = signal<boolean | null>(null);
  protected readonly holdBusy = signal(false);
  protected readonly holdError = signal<ApiError | null>(null);
  protected readonly holdStatus = signal<string | null>(null);
  protected readonly holdIdInvalid = computed(() => this.holdId().trim().length === 0);
  protected readonly errorKey = (error: ApiError) =>
    errorMessageKey(error, {
      legal_hold_active: marker('settings.retention.errors.legalHoldActive'),
      attachment_deletion_in_progress: marker(
        'settings.retention.errors.attachmentDeletionInProgress',
      ),
    });
  protected readonly runStatusKey = (status: string) =>
    status === 'running'
      ? marker('settings.retention.runs.status.running')
      : status === 'completed'
        ? marker('settings.retention.runs.status.completed')
        : marker('settings.retention.runs.status.other');
  private requests = new Subscription();

  constructor() {
    onTenantChange(({ to }) => {
      this.requests.unsubscribe();
      this.requests = new Subscription();
      this.resetForTenant();
      if (to && this.canManage()) {
        this.load();
        this.loadRuns();
      } else {
        this.loadState.set('denied');
        this.runsState.set('denied');
      }
    });
    if (this.canManage()) {
      this.load();
      this.loadRuns();
    } else {
      this.loadState.set('denied');
      this.runsState.set('denied');
    }
  }

  protected update(category: Category, field: 'enabled' | 'days', value: boolean | number): void {
    this.values.update((current) => ({
      ...current,
      [category]: { ...current[category], [field]: value },
    }));
    this.dirty.set(true);
  }
  protected valid(category: Category): boolean {
    const value = this.values()[category];
    return (
      !value.enabled || (Number.isInteger(value.days) && value.days >= 30 && value.days <= 3650)
    );
  }
  protected save(): void {
    if (!this.canManage() || this.visibleCategories().some((category) => !this.valid(category)))
      return;
    const policies: RetentionPolicyInput[] = this.visibleCategories().map((category) => ({
      category,
      enabled: this.values()[category].enabled,
      periodDays: this.values()[category].enabled ? this.values()[category].days : null,
    }));
    this.saving.set(true);
    this.saveError.set(null);
    this.requests.add(
      this.api.replacePolicy(policies).subscribe({
        next: ({ data }) => {
          this.apply(data);
          this.saving.set(false);
          this.dirty.set(false);
        },
        error: (error: ApiError) => {
          this.saveError.set(error);
          this.saving.set(false);
        },
      }),
    );
  }
  protected cancel(changeId: string): void {
    const cancelledCategory = this.policy()?.policies.find(
      (item) => item.pendingChange === changeId,
    )?.category;
    const drafts = this.values();
    this.saveError.set(null);
    this.requests.add(
      this.api.cancelPending(changeId).subscribe({
        next: () => {
          this.saveError.set(null);
          this.loadState.set('loading');
          this.loadError.set(null);
          this.requests.add(
            this.api.getPolicy().subscribe({
              next: ({ data }) => {
                this.policy.set(data);
                this.values.set(
                  this.valuesFromPolicy(data, (category) =>
                    category === cancelledCategory ? undefined : drafts[category],
                  ),
                );
                this.loadState.set('ready');
              },
              error: (error: ApiError) => {
                this.loadError.set(error);
                this.loadState.set('error');
              },
            }),
          );
        },
        error: (error: ApiError) => this.saveError.set(error),
      }),
    );
  }
  protected retry(): void {
    this.load();
  }
  protected retryRuns(): void {
    this.loadRuns();
  }
  protected loadMore(): void {
    const cursor = this.nextCursor();
    if (!cursor) return;
    this.runsState.set('loading');
    this.requests.add(
      this.api.runs(cursor).subscribe({
        next: ({ data }) => {
          this.runs.update((items) => [...items, ...data.items]);
          this.nextCursor.set(data.nextCursor ?? null);
          this.runsState.set('ready');
        },
        error: (error: ApiError) => {
          this.runsError.set(error);
          this.runsState.set('error');
        },
      }),
    );
  }
  protected setHold(): void {
    const id = this.holdId().trim();
    if (!id || this.holdBusy()) return;
    this.holdBusy.set(true);
    this.holdError.set(null);
    this.holdStatus.set(null);
    this.requests.add(
      this.api.setHold(this.holdType(), id, this.holdHeld() === true, this.holdReason()).subscribe({
        next: ({ data }) => {
          this.holdHeld.set(data.held);
          this.holdStatus.set(
            data.held
              ? marker('settings.retention.holds.enabled')
              : marker('settings.retention.holds.disabled'),
          );
          this.holdBusy.set(false);
        },
        error: (error: ApiError) => {
          this.holdError.set(error);
          this.holdBusy.set(false);
        },
      }),
    );
  }
  protected changeHoldType(value: string): void {
    this.holdType.set(value === 'conversations' ? 'conversations' : 'customers');
    this.holdHeld.set(null);
    this.holdStatus.set(null);
  }
  protected changeHoldId(value: string): void {
    this.holdId.set(value);
    this.holdHeld.set(null);
    this.holdStatus.set(null);
  }
  protected changeHoldState(value: string): void {
    this.holdHeld.set(value === '' ? null : value === 'held');
    this.holdStatus.set(null);
  }

  private load(): void {
    if (!this.canManage()) return;
    this.loadState.set('loading');
    this.loadError.set(null);
    this.requests.add(
      this.api.getPolicy().subscribe({
        next: ({ data }) => {
          this.apply(data);
          this.loadState.set('ready');
        },
        error: (error: ApiError) => {
          this.loadError.set(error);
          this.loadState.set('error');
        },
      }),
    );
  }
  private apply(data: RetentionPolicy): void {
    this.policy.set(data);
    this.values.set(this.valuesFromPolicy(data, () => undefined));
  }
  private valuesFromPolicy(
    data: RetentionPolicy,
    preserve: (category: Category) => { enabled: boolean; days: number } | undefined,
  ): Record<Category, { enabled: boolean; days: number }> {
    const current = this.values();
    const next = { ...current };
    for (const item of data.policies) {
      if (!(item.category in CATEGORY_KEYS)) continue;
      const category = item.category as Category;
      const draft = preserve(category);
      next[category] = draft ?? {
        enabled: item.pendingEnabled ?? item.enabled,
        days: item.pendingPeriodDays ?? item.periodDays ?? current[category].days,
      };
    }
    return next;
  }
  private loadRuns(): void {
    if (!this.canManage()) return;
    this.runsState.set('loading');
    this.requests.add(
      this.api.runs().subscribe({
        next: ({ data }) => {
          this.runs.set(data.items);
          this.nextCursor.set(data.nextCursor ?? null);
          this.runsState.set('ready');
        },
        error: (error: ApiError) => {
          this.runsError.set(error);
          this.runsState.set('error');
        },
      }),
    );
  }
  private resetForTenant(): void {
    this.policy.set(null);
    this.loadState.set('loading');
    this.loadError.set(null);
    this.saveError.set(null);
    this.saving.set(false);
    this.values.set({
      conversations_messages: { enabled: false, days: 365 },
      attachments: { enabled: false, days: 365 },
      ai_logs: { enabled: false, days: 365 },
      inactive_customers: { enabled: false, days: 365 },
    });
    this.dirty.set(false);
    this.runs.set([]);
    this.nextCursor.set(null);
    this.runsState.set('loading');
    this.runsError.set(null);
    this.holdType.set('customers');
    this.holdId.set('');
    this.holdReason.set('');
    this.holdHeld.set(null);
    this.holdBusy.set(false);
    this.holdError.set(null);
    this.holdStatus.set(null);
  }
}
