import { ChangeDetectionStrategy, Component, effect, inject, OnInit, signal } from '@angular/core';
import { FormsModule } from '@angular/forms';
import { TuiTextfield } from '@taiga-ui/core';
import { TranslocoPipe, provideTranslocoScope } from '@jsverse/transloco';
import { PermissionsService } from '../../../core/authz/permissions.service';
import { ApiError } from '../../../core/api/api.models';
import { errorMessageKey } from '../../../core/errors/error-message';
import { LocaleDatePipe } from '../../../core/i18n/format';
import { LocaleService } from '../../../core/i18n/locale.service';
import { marker } from '../../../core/i18n/marker';
import { InlineAlertComponent } from '../../../shared/components/inline-alert/inline-alert.component';
import { LoadingStateComponent } from '../../../shared/components/loading-state/loading-state.component';
import { ButtonComponent } from '../../../shared/components/button/button.component';
import { PageContainerComponent } from '../../../layout/page-container/page-container.component';
import { PageHeaderComponent } from '../../../layout/page-header/page-header.component';
import { AiCostRow } from './ai-costs-api.service';
import { AiCostsStore } from './ai-costs.store';

export function usdPerMillionToMicroUsd(value: string): number | null {
  const match = /^(0|[1-9]\d*)(?:\.(\d{1,6}))?$/.exec(value);
  if (!match) return null;
  const micros = BigInt(match[1]) * 1_000_000n + BigInt((match[2] ?? '').padEnd(6, '0') || '0');
  return micros <= 1_000_000_000_000n ? Number(micros) : null;
}

export function utcDateTimeInput(value: Date): string {
  return value.toISOString().slice(0, 16);
}

export function parseUtcDateTimeInput(value: string): string | null {
  if (!/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}$/.test(value)) return null;
  const parsed = new Date(`${value}:00.000Z`);
  if (!Number.isFinite(parsed.getTime()) || parsed.toISOString().slice(0, 16) !== value)
    return null;
  return parsed.toISOString();
}

@Component({
  selector: 'app-ai-costs',
  standalone: true,
  imports: [
    FormsModule,
    TuiTextfield,
    TranslocoPipe,
    LocaleDatePipe,
    InlineAlertComponent,
    LoadingStateComponent,
    ButtonComponent,
    PageContainerComponent,
    PageHeaderComponent,
  ],
  providers: [AiCostsStore, provideTranslocoScope('platform')],
  templateUrl: './ai-costs.component.html',
  styles: [
    `
      .toolbar,
      .price-grid {
        display: flex;
        gap: var(--app-space-3);
        flex-wrap: wrap;
        align-items: end;
        margin-block: var(--app-space-4);
      }
      .price-grid {
        display: grid;
        grid-template-columns: repeat(auto-fit, minmax(190px, 1fr));
      }
      .section {
        margin-block: var(--app-space-6);
      }
      .table-wrap {
        overflow: auto;
      }
      table {
        border-collapse: collapse;
        width: 100%;
      }
      th,
      td {
        padding: var(--app-space-2);
        border-bottom: 1px solid var(--app-border);
        text-align: start;
        white-space: nowrap;
      }
      .note {
        color: var(--app-text-2);
      }
      label {
        display: grid;
        gap: var(--app-space-1);
      }
      .input-sm {
        min-height: 2.5rem;
        padding-inline: var(--app-space-2);
        border: 1px solid var(--app-border);
        border-radius: var(--app-radius-md);
        background: var(--app-panel);
        color: var(--app-text);
        font: inherit;
        box-sizing: border-box;
      }
    `,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class AiCostsComponent implements OnInit {
  protected readonly store = inject(AiCostsStore);
  protected readonly permissions = inject(PermissionsService);
  private readonly locale = inject(LocaleService);
  protected provider = 'openai';
  protected model = '';
  protected inputRate = '';
  protected outputRate = '';
  protected cachedRate = '';
  protected cacheWriteRate = '';
  protected effectiveFrom = utcDateTimeInput(new Date());
  protected readonly invalidPrice = signal(false);
  protected readonly invalidEffectiveFrom = signal(false);
  protected from = this.store.from();
  protected to = this.store.to();
  protected grouping: 'day' | 'month' = 'day';
  private lastCreatedPriceId: string | null = null;

  constructor() {
    effect(() => {
      const created = this.store.createdPrice();
      if (created && created.id !== this.lastCreatedPriceId) {
        this.lastCreatedPriceId = created.id;
        this.resetPriceForm();
      }
    });
  }

  ngOnInit(): void {
    this.store.load(this.permissions.has('platform.admin'));
  }

  protected priceErrorKey(error: ApiError): string {
    if (error.status === 409) return marker('platform.costs.priceConflict');
    if (error.status === 422) return marker('platform.costs.priceInvalid');
    return errorMessageKey(error);
  }

  protected reportErrorKey(error: ApiError): string {
    return errorMessageKey(error);
  }

  protected money(microUsd: number, currency: string): string {
    const micros = BigInt(Math.trunc(microUsd));
    const whole = micros / 1_000_000n;
    const fractional = Number(micros % 1_000_000n);
    const format = new Intl.NumberFormat(this.locale.formatLocale(), {
      style: 'currency',
      currency,
      minimumFractionDigits: 6,
      maximumFractionDigits: 6,
    });
    const fraction = new Intl.NumberFormat(this.locale.formatLocale(), {
      useGrouping: false,
      minimumIntegerDigits: 6,
      maximumFractionDigits: 0,
    }).format(fractional);
    return format
      .formatToParts(whole)
      .map((part) => (part.type === 'fraction' ? fraction : part.value))
      .join('');
  }

  protected optionalMoney(microUsd: number | null | undefined, currency: string): string {
    return microUsd == null
      ? this.locale.translate(marker('platform.common.none'))
      : this.money(microUsd, currency);
  }

  protected incomplete(row: AiCostRow): boolean {
    return row.unknown_model_calls > 0 || row.not_computed_calls > 0;
  }

  protected hasIncomplete(rows: readonly AiCostRow[]): boolean {
    return rows.some((row) => this.incomplete(row));
  }

  protected scopeLabelKey(scope: string): string {
    if (scope === 'platform') return marker('platform.costs.scopePlatform');
    if (scope === 'tenant') return marker('platform.costs.scopeTenant');
    return marker('platform.costs.scopeUnknown');
  }

  protected applyRange(): void {
    this.store.applyRange(this.from, this.to, this.grouping);
  }

  protected addPrice(): void {
    const input = usdPerMillionToMicroUsd(this.inputRate);
    const output = usdPerMillionToMicroUsd(this.outputRate);
    const cached = this.cachedRate === '' ? null : usdPerMillionToMicroUsd(this.cachedRate);
    const cacheWrite =
      this.cacheWriteRate === '' ? null : usdPerMillionToMicroUsd(this.cacheWriteRate);
    const effectiveFrom = parseUtcDateTimeInput(this.effectiveFrom);
    if (effectiveFrom === null) {
      this.invalidPrice.set(false);
      this.invalidEffectiveFrom.set(true);
      return;
    }
    this.invalidEffectiveFrom.set(false);
    if (
      !this.model.trim() ||
      input === null ||
      output === null ||
      (this.cachedRate !== '' && cached === null) ||
      (this.cacheWriteRate !== '' && cacheWrite === null)
    ) {
      this.invalidPrice.set(true);
      return;
    }
    this.invalidPrice.set(false);
    this.store.createPrice({
      provider: this.provider,
      model: this.model,
      input_micro_usd_per_million: input,
      output_micro_usd_per_million: output,
      cached_input_micro_usd_per_million: cached,
      cache_write_micro_usd_per_million: cacheWrite,
      effective_from: effectiveFrom,
    });
  }

  private resetPriceForm(): void {
    this.model = '';
    this.inputRate = '';
    this.outputRate = '';
    this.cachedRate = '';
    this.cacheWriteRate = '';
    this.effectiveFrom = utcDateTimeInput(new Date());
    this.invalidPrice.set(false);
    this.invalidEffectiveFrom.set(false);
  }
}
