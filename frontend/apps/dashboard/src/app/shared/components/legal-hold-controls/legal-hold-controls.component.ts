import { ChangeDetectionStrategy, Component, input, output, signal } from '@angular/core';
import { TranslocoPipe, provideTranslocoScope } from '@jsverse/transloco';
import { ButtonComponent } from '../button/button.component';
import { InlineAlertComponent } from '../inline-alert/inline-alert.component';
import { LocaleDatePipe } from '../../../core/i18n/format';

type SubjectType = 'customer' | 'conversation';

@Component({
  selector: 'app-legal-hold-controls',
  imports: [ButtonComponent, InlineAlertComponent, LocaleDatePipe, TranslocoPipe],
  providers: [provideTranslocoScope('settings')],
  templateUrl: './legal-hold-controls.component.html',
  styles: [
    `
      .controls {
        display: grid;
        gap: var(--app-space-2);
      }
      h3 {
        margin: 0;
        font-size: var(--app-font-base);
      }
      input {
        min-height: 44px;
        min-width: 0;
        padding-inline: var(--app-space-3);
        border: 1px solid var(--app-border);
        border-radius: var(--app-radius-md);
        background: var(--app-panel);
        color: var(--app-text);
      }
      .actions {
        display: flex;
        flex-wrap: wrap;
        gap: var(--app-space-2);
      }
    `,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class LegalHoldControlsComponent {
  readonly subjectType = input.required<SubjectType>();
  readonly canManage = input(false);
  readonly held = input.required<boolean>();
  readonly heldSince = input<string | null>(null);
  readonly busyState = input<boolean | null>(null);
  readonly statusKey = input<string | null>(null);
  readonly errorKey = input<string | null>(null);
  readonly holdChange = output<{ held: boolean; reason: string }>();
  protected readonly reason = signal('');

  protected apply(held: boolean): void {
    if (!this.canManage() || this.busyState() !== null) return;
    this.holdChange.emit({ held, reason: this.reason() });
  }
}
