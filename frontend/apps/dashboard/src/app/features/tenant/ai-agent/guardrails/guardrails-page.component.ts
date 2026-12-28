import { ChangeDetectionStrategy, Component, computed, inject } from '@angular/core';
import { FormsModule } from '@angular/forms';
import { RouterLink } from '@angular/router';
import { TranslocoPipe, provideTranslocoScope } from '@jsverse/transloco';
import { PermissionsService } from '../../../../core/authz/permissions.service';
import { ApiError } from '../../../../core/api/api.models';
import { errorMessageKey } from '../../../../core/errors/error-message';
import { marker } from '../../../../core/i18n/marker';
import { APP_PATHS } from '../../../../core/router/app-paths';
import { PageContainerComponent } from '../../../../layout/page-container/page-container.component';
import { PageHeaderComponent } from '../../../../layout/page-header/page-header.component';
import { ButtonComponent } from '../../../../shared/components/button/button.component';
import { DashboardCardComponent } from '../../../../shared/components/dashboard-card/dashboard-card.component';
import { ErrorReferenceComponent } from '../../../../shared/components/error-reference/error-reference.component';
import { FormFieldComponent } from '../../../../shared/components/form-field/form-field.component';
import { InlineAlertComponent } from '../../../../shared/components/inline-alert/inline-alert.component';
import { LoadingStateComponent } from '../../../../shared/components/loading-state/loading-state.component';
import { GuardrailsStore } from './guardrails.store';

@Component({
  selector: 'app-guardrails-page',
  standalone: true,
  imports: [
    ButtonComponent,
    DashboardCardComponent,
    ErrorReferenceComponent,
    FormsModule,
    FormFieldComponent,
    InlineAlertComponent,
    LoadingStateComponent,
    PageContainerComponent,
    PageHeaderComponent,
    RouterLink,
    TranslocoPipe,
  ],
  providers: [GuardrailsStore, provideTranslocoScope('ai-agent')],
  templateUrl: './guardrails-page.component.html',
  styles: [
    `
      app-dashboard-card {
        display: block;
        margin-block-end: var(--app-space-4);
      }
      .page-link {
        color: var(--app-accent-strong);
        text-decoration: none;
      }
      .page-link:hover {
        text-decoration: underline;
      }
      .form {
        display: grid;
        gap: var(--app-space-4);
        max-width: 760px;
      }
      .field-control {
        width: 100%;
        box-sizing: border-box;
        min-height: 44px;
        padding: var(--app-space-2) var(--app-space-3);
        border: 1px solid var(--app-border);
        border-radius: var(--app-radius-md);
        background: var(--app-panel);
        color: var(--app-text);
        font: inherit;
      }
      textarea.field-control {
        min-height: 112px;
        resize: vertical;
        line-height: 1.5;
      }
      .field-control:focus-visible {
        outline: 3px solid var(--app-accent-soft);
        outline-offset: 2px;
        border-color: var(--app-accent);
      }
      .field-control:disabled {
        opacity: 0.7;
      }
      .hint,
      .read-only {
        margin: var(--app-space-2) 0 0;
        color: var(--app-text-3);
        font-size: var(--app-font-sm);
      }
      .read-only-values {
        display: grid;
        grid-template-columns: minmax(140px, 1fr) 2fr;
        gap: var(--app-space-3) var(--app-space-4);
        margin: 0;
      }
      .read-only-values dt {
        color: var(--app-text-2);
        font-weight: 600;
      }
      .read-only-values dd {
        margin: 0;
        overflow-wrap: anywhere;
      }
      .toggle {
        display: flex;
        align-items: flex-start;
        gap: var(--app-space-2);
      }
      .toggle input {
        inline-size: 20px;
        block-size: 20px;
        margin-block-start: 2px;
        flex: 0 0 auto;
      }
      .toggle-copy {
        display: grid;
        gap: var(--app-space-1);
      }
      .actions {
        display: flex;
        align-items: center;
        flex-wrap: wrap;
        gap: var(--app-space-3);
        margin-block-start: var(--app-space-4);
      }
      .back-link {
        display: inline-flex;
        flex-wrap: wrap;
        gap: var(--app-space-3);
      }
      .error-state {
        display: grid;
        justify-items: start;
        gap: var(--app-space-3);
        padding: var(--app-space-4);
      }
      @media (max-width: 640px) {
        .actions {
          align-items: stretch;
          flex-direction: column;
        }
      }
    `,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class GuardrailsPageComponent {
  protected readonly store = inject(GuardrailsStore);
  private readonly permissions = inject(PermissionsService);
  protected readonly canManage = computed(() => this.permissions.has('ai_agent.manage'));
  protected readonly APP_PATHS = APP_PATHS;

  protected readonly modeOptions = [
    { value: 'off', key: marker('ai-agent.guardrails.mode.off') },
    { value: 'redact', key: marker('ai-agent.guardrails.mode.redact') },
    { value: 'block', key: marker('ai-agent.guardrails.mode.block') },
  ] as const;
  protected readonly abuseActionOptions = [
    { value: 'off', key: marker('ai-agent.guardrails.abuseAction.off') },
    { value: 'safe_reply', key: marker('ai-agent.guardrails.abuseAction.safeReply') },
    { value: 'escalate', key: marker('ai-agent.guardrails.abuseAction.escalate') },
  ] as const;

  protected errorKey(error: ApiError | null): string {
    return error ? errorMessageKey(error) : 'errors.generic';
  }

  protected modeKey(value: string): string {
    return `ai-agent.guardrails.mode.${value}`;
  }

  protected abuseActionKey(value: string): string {
    const key = value === 'safe_reply' ? 'safeReply' : value;
    return `ai-agent.guardrails.abuseAction.${key}`;
  }

  protected setMaskProviderInput(event: Event): void {
    this.store.setMaskProviderInput((event.target as HTMLInputElement).checked);
  }
}
