import {
  ChangeDetectionStrategy,
  Component,
  computed,
  effect,
  inject,
  signal,
} from '@angular/core';
import { TranslocoPipe, provideTranslocoScope } from '@jsverse/transloco';
import { PermissionsService } from '../../../core/authz/permissions.service';
import { ApiError } from '../../../core/api/api.models';
import { errorMessageKey } from '../../../core/errors/error-message';
import { marker } from '../../../core/i18n/marker';
import { selectActiveTenant } from '../../../core/state/tenant-context.feature';
import { onTenantChange } from '../../../core/state/tenant-scope';
import { Store } from '@ngrx/store';
import { SlaSettings } from '../../../core/api/sla-settings-api.service';
import { PageContainerComponent } from '../../../layout/page-container/page-container.component';
import { PageHeaderComponent } from '../../../layout/page-header/page-header.component';
import { DashboardCardComponent } from '../../../shared/components/dashboard-card/dashboard-card.component';
import { SectionHeaderComponent } from '../../../shared/components/section-header/section-header.component';
import { ButtonComponent } from '../../../shared/components/button/button.component';
import { InlineAlertComponent } from '../../../shared/components/inline-alert/inline-alert.component';
import { ErrorReferenceComponent } from '../../../shared/components/error-reference/error-reference.component';
import { SlaSettingsStore } from './sla-settings.store';

type Unit = 'minutes' | 'hours';
type Target = 'firstResponse' | 'resolution';
const UNIT_SECONDS: Record<Unit, number> = { minutes: 60, hours: 3600 };
const MIN_SECONDS = 60;
const MAX_SECONDS = 2_592_000;
const WHOLE_SECOND_EPSILON = 1e-7;

@Component({
  selector: 'app-sla-settings',
  imports: [
    ButtonComponent,
    DashboardCardComponent,
    ErrorReferenceComponent,
    InlineAlertComponent,
    PageContainerComponent,
    PageHeaderComponent,
    SectionHeaderComponent,
    TranslocoPipe,
  ],
  providers: [SlaSettingsStore, provideTranslocoScope('settings')],
  templateUrl: './sla-settings.component.html',
  styles: [
    `
      .form {
        display: grid;
        gap: var(--app-space-4);
        max-width: 720px;
      }
      .target {
        display: grid;
        grid-template-columns: minmax(12rem, 1fr) minmax(8rem, 12rem) minmax(8rem, 10rem);
        align-items: center;
        gap: var(--app-space-3);
      }
      .target input,
      .target select {
        min-height: 44px;
        min-width: 0;
        padding-inline: var(--app-space-3);
        border: 1px solid var(--app-border);
        border-radius: var(--app-radius-md);
        background: var(--app-panel);
        color: var(--app-text);
      }
      .pause {
        display: flex;
        align-items: flex-start;
        gap: var(--app-space-2);
      }
      .pause input {
        inline-size: 20px;
        block-size: 20px;
      }
      .hint,
      .field-error {
        grid-column: 2 / -1;
        margin: calc(-1 * var(--app-space-2)) 0 0;
        color: var(--app-text-3);
      }
      .field-error {
        color: var(--app-red-text);
      }
      .actions {
        display: flex;
        align-items: center;
        flex-wrap: wrap;
        gap: var(--app-space-2);
      }
      @media (max-width: 640px) {
        .target {
          grid-template-columns: 1fr;
          align-items: start;
        }
        .hint,
        .field-error {
          grid-column: auto;
          margin-block-start: calc(-1 * var(--app-space-2));
        }
      }
    `,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class SlaSettingsComponent {
  protected readonly store = inject(SlaSettingsStore);
  private readonly permissions = inject(PermissionsService);
  private readonly globalStore = inject(Store);
  private readonly activeTenant = this.globalStore.selectSignal(selectActiveTenant);
  protected readonly canManage = computed(() => this.permissions.has('settings.manage'));
  protected readonly firstValue = signal('');
  protected readonly resolutionValue = signal('');
  protected readonly firstBadInput = signal(false);
  protected readonly resolutionBadInput = signal(false);
  protected readonly firstUnit = signal<Unit>('minutes');
  protected readonly resolutionUnit = signal<Unit>('minutes');
  protected readonly pause = signal(false);
  protected readonly draftReady = signal(false);
  private draftTenantId: string | null = null;
  protected readonly firstError = computed(() =>
    this.validate(this.firstValue(), this.firstUnit(), this.firstBadInput()),
  );
  protected readonly resolutionError = computed(() =>
    this.validate(this.resolutionValue(), this.resolutionUnit(), this.resolutionBadInput()),
  );
  protected readonly valid = computed(() => !this.firstError() && !this.resolutionError());
  protected readonly dirty = computed(() => {
    if (!this.draftReady() || this.store.status() !== 'success') return false;
    const draft = this.settingsFromForm();
    const original = this.store.original();
    return (
      draft.first_response_target_seconds !== original.first_response_target_seconds ||
      draft.resolution_target_seconds !== original.resolution_target_seconds ||
      draft.pause_while_waiting_on_customer !== original.pause_while_waiting_on_customer
    );
  });

  protected readonly units: readonly { value: Unit; key: string }[] = [
    { value: 'minutes', key: marker('settings.sla.minutes') },
    { value: 'hours', key: marker('settings.sla.hours') },
  ];

  constructor() {
    effect(() => {
      const status = this.store.status();
      const tenantId = this.activeTenant()?.id ?? null;
      if (status !== 'success' || this.draftTenantId === tenantId) return;
      this.loadForm(this.store.settings());
      this.draftTenantId = tenantId;
    });
    onTenantChange(() => {
      this.draftTenantId = null;
      this.draftReady.set(false);
      this.firstValue.set('');
      this.resolutionValue.set('');
      this.firstBadInput.set(false);
      this.resolutionBadInput.set(false);
      this.pause.set(false);
    });
  }

  protected setValue(target: Target, event: Event): void {
    const input = event.target as HTMLInputElement;
    const value = target === 'firstResponse' ? this.firstValue : this.resolutionValue;
    const badInput = target === 'firstResponse' ? this.firstBadInput : this.resolutionBadInput;
    badInput.set(input.validity.badInput);
    if (!input.validity.badInput) value.set(input.value);
  }

  protected setUnit(target: Target, event: Event): void {
    const unit = (event.target as HTMLSelectElement).value as Unit;
    const value = target === 'firstResponse' ? this.firstValue : this.resolutionValue;
    const oldUnit = target === 'firstResponse' ? this.firstUnit : this.resolutionUnit;
    const nextUnit = target === 'firstResponse' ? this.firstUnit : this.resolutionUnit;
    const badInput = target === 'firstResponse' ? this.firstBadInput : this.resolutionBadInput;
    const parsed = value();
    if (parsed !== '' && !badInput()) {
      const seconds = Number(parsed) * UNIT_SECONDS[oldUnit()];
      value.set(String(seconds / UNIT_SECONDS[unit]));
    }
    nextUnit.set(unit);
  }

  protected setPause(event: Event): void {
    this.pause.set((event.target as HTMLInputElement).checked);
  }

  protected save(): void {
    if (!this.valid()) return;
    this.store.save(this.settingsFromForm());
  }

  protected discard(): void {
    this.loadForm(this.store.original());
  }

  protected errorKey(error: ApiError | null): string {
    return errorMessageKey(error ?? { code: 'unknown_error', message: '', status: 0 });
  }

  private loadForm(settings: SlaSettings): void {
    this.firstUnit.set('minutes');
    this.resolutionUnit.set('minutes');
    this.firstValue.set(
      settings.first_response_target_seconds === null
        ? ''
        : String(settings.first_response_target_seconds / 60),
    );
    this.resolutionValue.set(
      settings.resolution_target_seconds === null
        ? ''
        : String(settings.resolution_target_seconds / 60),
    );
    this.firstBadInput.set(false);
    this.resolutionBadInput.set(false);
    this.pause.set(settings.pause_while_waiting_on_customer);
    this.draftReady.set(true);
  }

  private seconds(value: string, unit: Unit): number | null {
    if (value.trim() === '') return null;
    const seconds = Number(value) * UNIT_SECONDS[unit];
    if (!Number.isFinite(seconds)) return Number.NaN;
    const rounded = Math.round(seconds);
    return Math.abs(seconds - rounded) <= WHOLE_SECOND_EPSILON ? rounded : Number.NaN;
  }

  private validate(value: string, unit: Unit, badInput: boolean): string | null {
    if (badInput) return marker('settings.sla.validation.wholeSecond');
    const seconds = this.seconds(value, unit);
    if (seconds === null) return null;
    if (Number.isNaN(seconds)) return marker('settings.sla.validation.wholeSecond');
    if (seconds < MIN_SECONDS || seconds > MAX_SECONDS)
      return marker('settings.sla.validation.range');
    return null;
  }

  private settingsFromForm(): SlaSettings {
    return {
      first_response_target_seconds: this.seconds(this.firstValue(), this.firstUnit()) as
        number | null,
      resolution_target_seconds: this.seconds(this.resolutionValue(), this.resolutionUnit()) as
        number | null,
      pause_while_waiting_on_customer: this.pause(),
    };
  }
}
