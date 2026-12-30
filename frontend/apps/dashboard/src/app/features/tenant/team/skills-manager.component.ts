import {
  afterNextRender,
  ChangeDetectionStrategy,
  Component,
  ElementRef,
  Injector,
  inject,
  signal,
  viewChild,
  viewChildren,
} from '@angular/core';
import { TuiIcon } from '@taiga-ui/core';
import type { ApiError } from '../../../core/api/api.models';
import type { Skill } from '../../../core/api/tenant-api.models';
import { PermissionsService } from '../../../core/authz/permissions.service';
import { toApiError } from '../../../core/errors/api-error';
import { errorMessageKey } from '../../../core/errors/error-message';
import { marker } from '../../../core/i18n/marker';
import { onTenantChange } from '../../../core/state/tenant-scope';
import { TranslocoPipe, provideTranslocoScope } from '@jsverse/transloco';
import { ButtonComponent } from '../../../shared/components/button/button.component';
import { InlineAlertComponent } from '../../../shared/components/inline-alert/inline-alert.component';
import { TeamApiService } from './team-api.service';

@Component({
  selector: 'app-skills-manager',
  providers: [provideTranslocoScope('team')],
  imports: [ButtonComponent, InlineAlertComponent, TuiIcon, TranslocoPipe],
  templateUrl: './skills-manager.component.html',
  styles: [
    `
      .skills-manager {
        display: grid;
        gap: var(--app-space-3);
        padding: var(--app-space-4);
      }
      .header {
        display: flex;
        align-items: center;
        justify-content: space-between;
        gap: var(--app-space-2);
      }
      h3 {
        margin: 0;
        font-size: var(--app-font-base);
        font-weight: 700;
        color: var(--app-text);
      }
      .add-form {
        display: flex;
        gap: 6px;
      }
      .add-form input {
        height: 32px;
        padding: 0 8px;
        border: 1px solid var(--app-border);
        border-radius: var(--app-radius-sm);
        background: var(--app-panel);
        color: var(--app-text);
        font-size: var(--app-font-sm);
      }
      .add-btn {
        width: 32px;
        height: 32px;
        display: grid;
        place-items: center;
        border: 1px solid var(--app-accent);
        border-radius: var(--app-radius-sm);
        background: var(--app-accent);
        color: var(--app-accent-ink);
        cursor: pointer;
      }
      .skill-list {
        list-style: none;
        margin: 0;
        padding: 0;
        display: grid;
      }
      .skill-item {
        display: flex;
        align-items: center;
        gap: var(--app-space-3);
        padding: var(--app-space-2) 0;
        border-bottom: 1px solid var(--app-border);
      }
      .skill-item:last-child {
        border-bottom: none;
      }
      .skill-name {
        flex: 1;
        font-weight: 600;
        color: var(--app-text);
        cursor: pointer;
      }
      .skill-count {
        color: var(--app-text-3);
        font-size: var(--app-font-xs);
      }
      .delete-btn,
      .rename-btn {
        width: 28px;
        height: 28px;
        display: grid;
        place-items: center;
        border: 0;
        border-radius: var(--app-radius-sm);
        background: transparent;
        color: var(--app-text-3);
        cursor: pointer;
      }
      .delete-btn:hover {
        background: var(--app-red-soft);
        color: var(--app-red-text);
      }
      .rename-btn:hover {
        background: var(--app-panel-2);
        color: var(--app-text);
      }
      .empty {
        color: var(--app-text-3);
        font-style: italic;
        padding: var(--app-space-2) 0;
      }
    `,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class SkillsManagerComponent {
  private readonly api = inject(TeamApiService);
  private readonly permissions = inject(PermissionsService);
  readonly skills = signal<Skill[]>([]);
  readonly editingId = signal<string | null>(null);
  readonly loading = signal(true);
  readonly loadError = signal<ApiError | null>(null);
  readonly actionError = signal<ApiError | null>(null);
  readonly creating = signal(false);
  readonly canManage = () => this.permissions.has('members.manage');
  private readonly editInput = viewChild<ElementRef<HTMLInputElement>>('editInput');
  private readonly renameButtons = viewChildren<ElementRef<HTMLButtonElement>>('renameButton');
  private readonly injector = inject(Injector);

  constructor() {
    this.loadSkills();
    onTenantChange(() => this.editingId.set(null));
  }

  protected loadSkills(): void {
    this.loading.set(true);
    this.loadError.set(null);
    this.api.getSkills().subscribe({
      next: (res) => {
        this.skills.set(res.data);
        this.loading.set(false);
      },
      error: (error: unknown) => {
        this.loadError.set(toApiError(error));
        this.loading.set(false);
      },
    });
  }

  addSkill(input: HTMLInputElement, event?: Event): void {
    if (event instanceof KeyboardEvent && event.isComposing) return;
    event?.preventDefault();
    if (this.loading() || this.loadError() || this.creating()) return;
    const submittedValue = input.value;
    const name = submittedValue.trim();
    if (!name) return;
    this.actionError.set(null);
    this.creating.set(true);
    this.api.createSkill({ name }).subscribe({
      next: (res) => {
        this.skills.update((list) => [...list, res.data]);
        if (input.value === submittedValue) input.value = '';
        this.creating.set(false);
      },
      error: (error: unknown) => {
        this.actionError.set(toApiError(error));
        this.creating.set(false);
      },
    });
  }

  renameSkill(id: string, name: string, event?: Event): void {
    if (event instanceof KeyboardEvent && event.isComposing) return;
    event?.preventDefault();
    if (this.editingId() !== id) return;
    this.editingId.set(null);
    const trimmed = name.trim();
    if (!trimmed) return;
    this.actionError.set(null);
    this.api.renameSkill(id, { name: trimmed }).subscribe({
      next: (res) => {
        this.skills.update((list) => list.map((s) => (s.id === id ? res.data : s)));
      },
      error: (error: unknown) => this.actionError.set(toApiError(error)),
    });
  }

  handleRenameEnter(id: string, input: HTMLInputElement, event: Event): void {
    if (event instanceof KeyboardEvent && event.isComposing) return;
    this.renameSkill(id, input.value, event);
    this.focusRename(id);
  }

  deleteSkill(id: string): void {
    this.actionError.set(null);
    this.api.deleteSkill(id).subscribe({
      next: () => {
        this.skills.update((list) => list.filter((s) => s.id !== id));
      },
      error: (error: unknown) => this.actionError.set(toApiError(error)),
    });
  }

  startEdit(id: string): void {
    this.actionError.set(null);
    this.editingId.set(id);
    afterNextRender(
      () => {
        if (this.editingId() === id) this.editInput()?.nativeElement.focus();
      },
      { injector: this.injector },
    );
  }

  cancelEdit(id: string, event: Event): void {
    event.stopPropagation();
    if (this.editingId() === id) {
      this.editingId.set(null);
      this.focusRename(id);
    }
  }

  protected focusRename(id: string): void {
    this.renameButtons()
      .find(({ nativeElement }) => nativeElement.getAttribute('data-skill-id') === id)
      ?.nativeElement.focus();
  }

  errorKey(error: ApiError): string {
    const duplicateName = marker('team.skills.duplicate');
    return errorMessageKey(error, { conflict: duplicateName, 409: duplicateName });
  }
}
