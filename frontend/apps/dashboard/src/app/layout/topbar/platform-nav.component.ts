import {
  ChangeDetectionStrategy,
  Component,
  ElementRef,
  HostListener,
  Injector,
  afterNextRender,
  computed,
  inject,
  signal,
} from '@angular/core';
import { Router } from '@angular/router';
import { TuiIcon } from '@taiga-ui/core';
import { Permission } from '../../core/authz/permissions';
import { PermissionsService } from '../../core/authz/permissions.service';
import { APP_PATHS } from '../../core/router/app-paths';
import { TranslocoPipe } from '@jsverse/transloco';
import { marker } from '../../core/i18n/marker';

interface PlatformDestination {
  /** Catalog key of the destination's name. */
  readonly label: string;
  readonly path: string;
  readonly permission: Permission;
}

const PLATFORM_DESTINATIONS: readonly PlatformDestination[] = [
  {
    label: marker('platformNav.tenants'),
    path: `/${APP_PATHS.platform.base}/${APP_PATHS.platform.tenants}`,
    permission: 'platform.tenants.list',
  },
  {
    label: marker('platformNav.auditLogs'),
    path: `/${APP_PATHS.platform.base}/${APP_PATHS.platform.auditLogs}`,
    permission: 'platform.audit.view',
  },
  {
    label: marker('platformNav.billing'),
    path: `/${APP_PATHS.platform.base}/${APP_PATHS.platform.billing}`,
    permission: 'platform.billing.view',
  },
  {
    label: marker('platformNav.systemHealth'),
    path: `/${APP_PATHS.platform.base}/${APP_PATHS.platform.systemHealth}`,
    permission: 'platform.diagnostics.view',
  },
  {
    label: marker('platformNav.aiProviders'),
    path: `/${APP_PATHS.platform.base}/${APP_PATHS.platform.aiProviders}`,
    permission: 'platform.diagnostics.view',
  },
  {
    label: marker('platformNav.aiCosts'),
    path: `/${APP_PATHS.platform.base}/${APP_PATHS.platform.aiCosts}`,
    permission: 'platform.analytics.view',
  },
  {
    label: marker('platformNav.overview'),
    path: `/${APP_PATHS.platform.base}/${APP_PATHS.platform.overviewPlaceholder}`,
    permission: 'platform.analytics.view',
  },
] as const;

@Component({
  selector: 'app-platform-nav',
  imports: [TuiIcon, TranslocoPipe],
  templateUrl: './platform-nav.component.html',
  styles: [
    `
      .nav {
        position: relative;
      }
      .trigger {
        height: 38px;
        display: inline-flex;
        align-items: center;
        gap: var(--app-space-2);
        padding: 0 var(--app-space-3);
        border: 1px solid var(--app-border);
        border-radius: var(--app-radius-md);
        background: var(--app-panel);
        color: var(--app-text);
        cursor: pointer;
        font: inherit;
        white-space: nowrap;
      }
      .trigger:hover {
        background: var(--app-panel-2);
        border-color: var(--app-border-strong);
      }
      .trigger:focus-visible {
        outline: 3px solid var(--app-accent-soft);
        outline-offset: 2px;
      }
      .dropdown {
        position: absolute;
        top: calc(100% + 4px);
        inset-inline-end: 0;
        min-width: 200px;
        background: var(--app-panel);
        border: 1px solid var(--app-border);
        border-radius: var(--app-radius-md);
        box-shadow: var(--app-shadow-lg);
        z-index: 100;
        overflow: hidden;
      }
      .option {
        width: 100%;
        display: flex;
        align-items: center;
        gap: var(--app-space-2);
        padding: var(--app-space-2) var(--app-space-3);
        border: 0;
        background: transparent;
        color: var(--app-text);
        cursor: pointer;
        text-align: start;
        font: inherit;
        white-space: nowrap;
      }
      .option:hover {
        background: var(--app-fill-hover);
      }
    `,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class PlatformNavComponent {
  private readonly permissions = inject(PermissionsService);
  private readonly router = inject(Router);
  private readonly elementRef = inject(ElementRef);
  private readonly injector = inject(Injector);

  protected readonly open = signal(false);
  protected readonly destinations = computed(() =>
    PLATFORM_DESTINATIONS.filter((d) => this.permissions.has(d.permission)),
  );

  toggle(): void {
    this.open.update((v) => !v);
    if (this.open()) {
      // The items exist once the menu has rendered; the first one takes focus every time it opens.
      afterNextRender(() => this.focusFirstOption(), { injector: this.injector });
    } else {
      this.focusTrigger();
    }
  }

  close(): void {
    this.open.set(false);
    this.focusTrigger();
  }

  navigate(dest: PlatformDestination): void {
    this.close();
    this.router.navigate([dest.path]);
  }

  protected onDropdownKeydown(event: KeyboardEvent): void {
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      const items = Array.from(
        this.elementRef.nativeElement.querySelectorAll('.option'),
      ) as HTMLElement[];
      const current = document.activeElement as HTMLElement | null;
      const currentIndex = items.indexOf(current as HTMLElement);
      let nextIndex: number;
      if (event.key === 'ArrowDown') {
        nextIndex = currentIndex < items.length - 1 ? currentIndex + 1 : 0;
      } else {
        nextIndex = currentIndex > 0 ? currentIndex - 1 : items.length - 1;
      }
      items[nextIndex]?.focus();
    }
  }

  private focusTrigger(): void {
    (this.elementRef.nativeElement.querySelector('.trigger') as HTMLElement)?.focus();
  }

  private focusFirstOption(): void {
    const items = Array.from(
      this.elementRef.nativeElement.querySelectorAll('.option'),
    ) as HTMLElement[];
    items[0]?.focus();
  }

  @HostListener('document:click', ['$event'])
  onDocumentClick(event: MouseEvent): void {
    if (!this.open()) return;
    if (!this.elementRef.nativeElement.contains(event.target)) {
      // The click already moved focus to what it hit. Only a click that landed on nothing
      // focusable leaves focus on the page body, and then the trigger gets it back.
      const active = document.activeElement;
      this.open.set(false);
      if (!active || active === document.body) this.focusTrigger();
    }
  }

  @HostListener('document:keydown.escape')
  onEscape(): void {
    // Escape is heard on the whole page: only an open menu has anything to close, and a closed
    // one must not pull focus away from whatever the key was pressed in.
    if (!this.open()) return;
    this.close();
  }
}
