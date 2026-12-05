import {
  afterNextRender,
  ChangeDetectionStrategy,
  Component,
  computed,
  ElementRef,
  effect,
  inject,
  Injector,
  signal,
  viewChild,
} from '@angular/core';
import { Location } from '@angular/common';
import { ActivatedRoute, Router } from '@angular/router';
import { TranslocoPipe, provideTranslocoScope } from '@jsverse/transloco';
import { firstValueFrom, take } from 'rxjs';
import { ApiError } from '../../../core/api/api.models';
import { NotificationPreferencesApiService } from '../../../core/api/notification-preferences-api.service';
import { toApiError } from '../../../core/errors/api-error';
import { marker } from '../../../core/i18n/marker';
import { APP_PATHS } from '../../../core/router/app-paths';
import { ErrorReferenceComponent } from '../../../shared/components/error-reference/error-reference.component';
import { AuthCardComponent } from '../auth-card/auth-card.component';

type UnsubscribeState = 'confirm' | 'working' | 'done' | 'missing-token' | 'rate-limited' | 'error';

@Component({
  selector: 'app-unsubscribe',
  providers: [provideTranslocoScope('notifications')],
  imports: [AuthCardComponent, ErrorReferenceComponent, TranslocoPipe],
  templateUrl: './unsubscribe.component.html',
  styles: [
    `
      .state {
        color: var(--app-text-2);
        margin-block: var(--app-space-4);
      }
      .spinner {
        display: inline-block;
        inline-size: 1em;
        block-size: 1em;
        margin-inline-end: var(--app-space-2);
        border: 2px solid var(--app-border);
        border-inline-start-color: var(--app-accent-strong);
        border-radius: 50%;
        vertical-align: -0.15em;
        animation: spin 0.8s linear infinite;
      }
      @keyframes spin {
        to {
          transform: rotate(1turn);
        }
      }
      .actions {
        display: flex;
        flex-wrap: wrap;
        justify-content: center;
        gap: var(--app-space-3);
        margin-block-start: var(--app-space-4);
      }
      a,
      button {
        min-height: 44px;
        display: inline-flex;
        align-items: center;
        justify-content: center;
        padding-inline: var(--app-space-3);
        border: 1px solid var(--app-border);
        border-radius: var(--app-radius-md);
        background: var(--app-panel);
        color: var(--app-accent-strong);
        font: inherit;
        cursor: pointer;
      }
      button.primary {
        border-color: var(--app-accent);
        background: var(--app-accent);
        color: var(--app-accent-ink);
        font-weight: 650;
      }
      a:focus-visible,
      button:focus-visible {
        outline: 3px solid var(--app-accent-soft);
        outline-offset: 2px;
      }
      .reference {
        display: block;
        text-align: center;
      }
    `,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class UnsubscribeComponent {
  private readonly route = inject(ActivatedRoute);
  private readonly router = inject(Router);
  private readonly location = inject(Location);
  private readonly api = inject(NotificationPreferencesApiService);
  private readonly injector = inject(Injector);
  private token = '';
  private requestActive = false;
  private readonly resultHeading = viewChild<ElementRef<HTMLElement>>('resultHeading');

  protected readonly state = signal<UnsubscribeState>('missing-token');
  protected readonly error = signal<ApiError | null>(null);
  protected readonly title = marker('notifications.unsubscribe.title');
  protected readonly headingKey = computed(() => {
    switch (this.state()) {
      case 'confirm':
        return marker('notifications.unsubscribe.confirmHeading');
      case 'working':
        return marker('notifications.unsubscribe.title');
      case 'done':
        return marker('notifications.unsubscribe.doneHeading');
      case 'missing-token':
        return marker('notifications.unsubscribe.missingHeading');
      case 'rate-limited':
        return marker('notifications.unsubscribe.rateLimitedHeading');
      case 'error':
        return marker('notifications.unsubscribe.errorHeading');
    }
  });
  protected readonly preferencesUrl = `/${APP_PATHS.tenant.base}/${APP_PATHS.tenant.settingsNotifications}`;

  constructor() {
    effect(() => {
      if (this.state() !== 'working') {
        afterNextRender(() => this.resultHeading()?.nativeElement.focus(), {
          injector: this.injector,
        });
      }
    });

    this.route.queryParamMap.pipe(take(1)).subscribe((params) => {
      const token = params.get('token') ?? '';
      if (!token) {
        this.state.set('missing-token');
        return;
      }
      this.token = token;
      void this.removeTokenThenConfirm();
    });
  }

  protected async requestUnsubscribe(): Promise<void> {
    if (!this.token || this.requestActive) return;
    await this.submit();
  }

  private async removeTokenThenConfirm(): Promise<void> {
    try {
      const navigated = await this.router.navigate([], {
        relativeTo: this.route,
        queryParams: {},
        queryParamsHandling: '',
        replaceUrl: true,
      });
      if (!navigated) this.removeQueryFromHistory();
    } catch {
      this.removeQueryFromHistory();
    }
    this.state.set('confirm');
  }

  private async submit(): Promise<void> {
    if (!this.token || this.requestActive) return;
    this.requestActive = true;
    this.error.set(null);
    this.state.set('working');
    try {
      await firstValueFrom(this.api.unsubscribe(this.token).pipe(take(1)));
      this.state.set('done');
    } catch (failure) {
      const apiError = toApiError(failure);
      this.error.set(apiError);
      this.state.set(apiError.status === 429 ? 'rate-limited' : 'error');
    } finally {
      this.requestActive = false;
    }
  }

  private removeQueryFromHistory(): void {
    const pathWithoutQuery = this.router.url.split(/[?#]/, 1)[0] ?? `/${APP_PATHS.unsubscribe}`;
    this.location.replaceState(pathWithoutQuery);
  }
}
