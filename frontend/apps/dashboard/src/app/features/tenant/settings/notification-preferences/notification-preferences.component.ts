import { ChangeDetectionStrategy, Component, computed, inject } from '@angular/core';
import { TranslocoPipe, provideTranslocoScope } from '@jsverse/transloco';
import { PermissionsService } from '../../../../core/authz/permissions.service';
import { ApiError } from '../../../../core/api/api.models';
import { errorMessageKey } from '../../../../core/errors/error-message';
import { marker } from '../../../../core/i18n/marker';
import { PageContainerComponent } from '../../../../layout/page-container/page-container.component';
import { PageHeaderComponent } from '../../../../layout/page-header/page-header.component';
import { DashboardCardComponent } from '../../../../shared/components/dashboard-card/dashboard-card.component';
import { SectionHeaderComponent } from '../../../../shared/components/section-header/section-header.component';
import { ButtonComponent } from '../../../../shared/components/button/button.component';
import { InlineAlertComponent } from '../../../../shared/components/inline-alert/inline-alert.component';
import { ErrorReferenceComponent } from '../../../../shared/components/error-reference/error-reference.component';
import {
  DeliveryMode,
  NOTIFICATION_KINDS,
  NotificationKind,
  NotificationPreferencesStore,
  PreferenceRow,
} from './notification-preferences.store';

@Component({
  selector: 'app-notification-preferences',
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
  providers: [NotificationPreferencesStore, provideTranslocoScope('notifications')],
  templateUrl: './notification-preferences.component.html',
  styles: [
    `
      .sections {
        display: grid;
        gap: var(--app-space-4);
      }
      .rows {
        display: grid;
        gap: var(--app-space-3);
      }
      .row {
        display: grid;
        grid-template-columns: minmax(12rem, 1fr) minmax(10rem, auto) minmax(12rem, 15rem);
        align-items: center;
        gap: var(--app-space-3);
        padding-block: var(--app-space-3);
        border-bottom: 1px solid var(--app-border);
      }
      .row:last-child {
        border-bottom: 0;
      }
      .row-title {
        font-weight: 650;
      }
      .row-source {
        margin: var(--app-space-1) 0 0;
        color: var(--app-text-3);
      }
      .toggle {
        display: inline-flex;
        align-items: center;
        gap: var(--app-space-2);
        min-height: 44px;
        width: fit-content;
        cursor: pointer;
      }
      .toggle input {
        inline-size: 20px;
        block-size: 20px;
        accent-color: var(--app-accent-strong);
      }
      select {
        min-height: 44px;
        padding-inline: var(--app-space-3);
        border: 1px solid var(--app-border);
        border-radius: var(--app-radius-md);
        background: var(--app-panel);
        color: var(--app-text);
      }
      .row-controls {
        display: grid;
        gap: var(--app-space-1);
      }
      .actions {
        display: flex;
        align-items: center;
        flex-wrap: wrap;
        gap: var(--app-space-2);
        margin-block-start: var(--app-space-3);
      }
      .suppressed {
        display: flex;
        align-items: center;
        justify-content: space-between;
        flex-wrap: wrap;
        gap: var(--app-space-3);
        padding: var(--app-space-3);
        border: 1px solid var(--app-amber);
        border-radius: var(--app-radius-md);
        background: var(--app-amber-soft);
        color: var(--app-amber-text);
      }
      .suppressed p {
        margin: 0;
      }
      .state {
        margin-block: var(--app-space-3);
      }
      @media (max-width: 760px) {
        .row {
          grid-template-columns: 1fr;
          align-items: start;
        }
      }
    `,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class NotificationPreferencesComponent {
  protected readonly store = inject(NotificationPreferencesStore);
  private readonly permissions = inject(PermissionsService);
  protected readonly canManageDefaults = computed(() => this.permissions.has('settings.manage'));
  protected readonly allEmailKindsDisabled = computed(() =>
    this.store.preferences().every((row) => !row.enabled),
  );
  protected readonly kinds = NOTIFICATION_KINDS;
  protected readonly modes: readonly { value: DeliveryMode; key: string }[] = [
    { value: 'immediate', key: marker('notifications.mode.immediate') },
    { value: 'digest', key: marker('notifications.mode.digest') },
  ];
  protected readonly kindKeys: Record<NotificationKind, string> = {
    'escalation.new': marker('notifications.kind.escalationNew'),
    'conversation.assigned': marker('notifications.kind.conversationAssigned'),
    'ai.response_failed': marker('notifications.kind.aiResponseFailed'),
    'tool.approval_required': marker('notifications.kind.toolApprovalRequired'),
  };

  protected kindKey(kind: NotificationKind): string {
    return this.kindKeys[kind];
  }

  protected sourceKey(source: PreferenceRow['source']): string {
    return source === 'member'
      ? marker('notifications.source.you')
      : source === 'tenant'
        ? marker('notifications.source.workspace')
        : marker('notifications.source.platform');
  }

  protected errorKey(error: ApiError | null): string {
    return errorMessageKey(error ?? { code: 'unknown_error', message: '', status: 0 });
  }

  protected setEnabled(kind: NotificationKind, enabled: boolean, defaults = false): void {
    if (defaults) this.store.setDefault(kind, { enabled });
    else this.store.setPreference(kind, { enabled });
  }

  protected enabledChanged(kind: NotificationKind, event: Event, defaults = false): void {
    const target = event.target;
    if (target instanceof HTMLInputElement) this.setEnabled(kind, target.checked, defaults);
  }

  protected setMode(kind: NotificationKind, mode: string, defaults = false): void {
    if (mode !== 'immediate' && mode !== 'digest') return;
    if (defaults) this.store.setDefault(kind, { mode });
    else this.store.setPreference(kind, { mode });
  }

  protected modeChanged(kind: NotificationKind, event: Event, defaults = false): void {
    const target = event.target;
    if (target instanceof HTMLSelectElement) this.setMode(kind, target.value, defaults);
  }
}
