import { ChangeDetectionStrategy, Component, input } from '@angular/core';
import { TranslocoPipe, provideTranslocoScope } from '@jsverse/transloco';
import { SlaEntry } from '../../../core/api/tenant-api.models';
import { marker } from '../../../core/i18n/marker';

@Component({
  selector: 'app-sla-badge',
  imports: [TranslocoPipe],
  providers: [provideTranslocoScope('conversations')],
  templateUrl: './sla-badge.component.html',
  styles: [
    `
      .sla-badge {
        display: inline-flex;
        align-items: center;
        padding: 1px 7px;
        border-radius: 999px;
        background: var(--app-panel-2);
        color: var(--app-text-2);
        font-size: 10px;
        font-weight: 700;
        white-space: nowrap;
      }
      .sla-badge.at-risk {
        background: var(--app-amber-soft);
        color: var(--app-amber-text);
      }
      .sla-badge.breached {
        background: var(--app-red-soft);
        color: var(--app-red-text);
      }
      .sla-badge.paused {
        background: var(--app-panel-2);
        color: var(--app-text-2);
      }
    `,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class SlaBadgeComponent {
  readonly entry = input.required<SlaEntry>();

  protected labelKey(): string {
    switch (this.entry().state) {
      case 'breached':
        return marker('conversations.sla.breached');
      case 'at_risk':
        return marker('conversations.sla.dueSoon');
      case 'paused':
        return marker('conversations.sla.paused');
      default:
        return marker('conversations.sla.timeLeft');
    }
  }

  protected minutes(): number {
    return Math.max(0, Math.ceil((this.entry().secondsLeft ?? 0) / 60));
  }

  protected tone(): string {
    return this.entry().state === 'breached'
      ? 'breached'
      : this.entry().state === 'at_risk'
        ? 'at-risk'
        : this.entry().state === 'paused'
          ? 'paused'
          : '';
  }
}
