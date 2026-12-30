import { ChangeDetectionStrategy, Component, computed, inject, signal } from '@angular/core';
import { finalize } from 'rxjs';
import { FormsModule } from '@angular/forms';
import { RouterLink } from '@angular/router';
import { TuiIcon } from '@taiga-ui/core';
import { TranslocoPipe, provideTranslocoScope } from '@jsverse/transloco';
import { ApiError } from '../../../core/api/api.models';
import { KnowledgeItemStatus } from '../../../core/api/knowledge.models';
import { errorMessageKey } from '../../../core/errors/error-message';
import { LocaleDatePipe } from '../../../core/i18n/format';
import { LocaleService } from '../../../core/i18n/locale.service';
import { ErrorReferenceComponent } from '../../../shared/components/error-reference/error-reference.component';
import { statusKey, statusTone, typeKey } from './knowledge-labels';
import { APP_PATHS } from '../../../core/router/app-paths';
import { PermissionsService } from '../../../core/authz/permissions.service';
import { DashboardCardComponent } from '../../../shared/components/dashboard-card/dashboard-card.component';
import { EmptyStateComponent } from '../../../shared/components/empty-state/empty-state.component';
import { LoadingStateComponent } from '../../../shared/components/loading-state/loading-state.component';
import { PageContainerComponent } from '../../../layout/page-container/page-container.component';
import { PageHeaderComponent } from '../../../layout/page-header/page-header.component';
import { SearchInputComponent } from '../../../shared/components/search-input/search-input.component';
import { SectionHeaderComponent } from '../../../shared/components/section-header/section-header.component';
import { StatusBadgeComponent } from '../../../shared/components/status-badge/status-badge.component';
import { ToolbarComponent } from '../../../shared/components/toolbar/toolbar.component';
import { CategoryManagerComponent } from './category-manager.component';
import { IndexStatusBadgeComponent } from './index-status-badge.component';
import { KnowledgeStore } from './knowledge.store';
import { UploadDocumentComponent } from './upload-document.component';
import { KnowledgeApiService } from './knowledge-api.service';
import { saveDownloadedFile } from '../../../core/api/file-download';
import { isApiError } from '../../../core/errors/api-error';
import { onTenantChange } from '../../../core/state/tenant-scope';

@Component({
  selector: 'app-knowledge-base',
  imports: [
    CategoryManagerComponent,
    DashboardCardComponent,
    EmptyStateComponent,
    ErrorReferenceComponent,
    FormsModule,
    IndexStatusBadgeComponent,
    LoadingStateComponent,
    LocaleDatePipe,
    PageContainerComponent,
    PageHeaderComponent,
    RouterLink,
    SearchInputComponent,
    SectionHeaderComponent,
    StatusBadgeComponent,
    ToolbarComponent,
    TranslocoPipe,
    TuiIcon,
    UploadDocumentComponent,
  ],
  providers: [KnowledgeStore, provideTranslocoScope('knowledge-base')],
  templateUrl: './knowledge-base.component.html',
  styles: [
    `
      .new-btn {
        display: inline-flex;
        align-items: center;
        gap: var(--app-space-2);
        height: 38px;
        padding: 0 var(--app-space-4);
        border: 1px solid var(--app-accent);
        border-radius: var(--app-radius-md);
        background: var(--app-accent);
        color: var(--app-accent-ink);
        font-weight: 650;
        font-size: var(--app-font-sm);
        text-decoration: none;
        cursor: pointer;
      }
      .new-btn:hover {
        opacity: 0.92;
      }
      .upload-btn {
        display: inline-flex;
        align-items: center;
        gap: var(--app-space-2);
        height: 38px;
        padding: 0 var(--app-space-4);
        border: 1px solid var(--app-border);
        border-radius: var(--app-radius-md);
        background: var(--app-panel);
        color: var(--app-text);
        font-weight: 650;
        font-size: var(--app-font-sm);
        cursor: pointer;
      }
      .upload-btn:hover {
        background: var(--app-panel-2);
      }
      select {
        height: 38px;
        border: 1px solid var(--app-border);
        border-radius: var(--app-radius-md);
        background: var(--app-panel);
        color: var(--app-text);
        padding: 0 var(--app-space-3);
        font-weight: 650;
      }
      .stack {
        display: grid;
        gap: var(--app-space-4);
      }
      .cards {
        display: grid;
        grid-template-columns: repeat(3, minmax(0, 1fr));
        gap: var(--app-space-4);
      }
      .article-head {
        display: flex;
        justify-content: space-between;
        gap: var(--app-space-3);
      }
      strong {
        display: block;
        color: var(--app-text);
      }
      .article-head span {
        display: block;
        margin-top: 4px;
        color: var(--app-text-3);
        font-size: var(--app-font-xs);
      }
      .detail-link {
        display: grid;
        place-items: center;
        width: 32px;
        height: 32px;
        border-radius: var(--app-radius-md);
        color: var(--app-text-2);
        text-decoration: none;
        flex-shrink: 0;
      }
      .detail-link:hover {
        background: var(--app-panel-2);
        color: var(--app-text);
      }
      .badges {
        display: flex;
        gap: var(--app-space-2);
        flex-wrap: wrap;
        align-items: center;
      }
      .tag-count {
        font-size: var(--app-font-xs);
        color: var(--app-text-3);
      }
      .card-actions {
        display: flex;
        gap: var(--app-space-2);
      }
      .action-link {
        display: inline-flex;
        align-items: center;
        gap: var(--app-space-1);
        height: 30px;
        padding: 0 var(--app-space-3);
        border-radius: var(--app-radius-md);
        background: var(--app-panel-2);
        color: var(--app-text-2);
        font-size: var(--app-font-xs);
        font-weight: 650;
        text-decoration: none;
      }
      .action-link:hover {
        background: var(--app-accent-soft);
        color: var(--app-accent-strong);
      }
      .load-more {
        display: flex;
        justify-content: center;
      }
      .load-more button {
        height: 38px;
        padding: 0 var(--app-space-6);
        border: 1px solid var(--app-border);
        border-radius: var(--app-radius-md);
        background: var(--app-panel);
        color: var(--app-text);
        font-weight: 650;
        cursor: pointer;
      }
      .load-more button:disabled {
        opacity: 0.6;
        cursor: default;
      }
      @media (max-width: 1100px) {
        .cards {
          grid-template-columns: repeat(2, minmax(0, 1fr));
        }
      }
      @media (max-width: 768px) {
        .cards {
          grid-template-columns: 1fr;
        }
      }
    `,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KnowledgeBaseComponent {
  readonly store = inject(KnowledgeStore);
  private readonly permissions = inject(PermissionsService);
  private readonly locale = inject(LocaleService);
  private readonly knowledgeApi = inject(KnowledgeApiService);
  protected readonly downloadingIds = signal<ReadonlySet<string>>(new Set());
  protected readonly unavailableIds = signal<ReadonlySet<string>>(new Set());
  protected readonly downloadErrors = signal<ReadonlyMap<string, ApiError>>(new Map());
  protected readonly APP_PATHS = APP_PATHS;
  protected readonly statusKey = statusKey;
  protected readonly typeKey = typeKey;
  protected readonly statusTone = statusTone;

  constructor() {
    onTenantChange(() => {
      this.downloadingIds.set(new Set());
      this.unavailableIds.set(new Set());
      this.downloadErrors.set(new Map());
    });
  }

  protected readonly query = signal('');
  protected readonly categoryFilter = signal('');
  protected readonly statusFilter = signal('');
  protected readonly tagFilter = signal('');
  protected readonly showCategoryManager = signal(false);

  protected readonly canManage = computed(() => this.permissions.has('knowledge_base.manage'));
  protected readonly canViewKnowledge = computed(() => this.permissions.has('knowledge_base.view'));

  protected readonly items = computed(() => {
    const q = this.query().trim().toLowerCase();
    const cat = this.categoryFilter();
    return this.store.items().filter((item) => {
      const matchesQuery = q
        ? `${item.title} ${item.categoryName ?? ''}`.toLowerCase().includes(q)
        : true;
      const matchesCategory = !cat || item.categoryId === cat;
      return matchesQuery && matchesCategory;
    });
  });

  protected readonly hasData = computed(() => this.store.items().length > 0);

  protected readonly uploadOpen = signal(false);

  protected onUploaded(): void {
    this.uploadOpen.set(false);
    this.store.loadList();
  }

  protected downloadFile(id: string): void {
    if (!this.canViewKnowledge() || this.downloadingIds().has(id)) return;
    this.downloadingIds.set(new Set(this.downloadingIds()).add(id));
    this.unavailableIds.set(new Set([...this.unavailableIds()].filter((item) => item !== id)));
    this.downloadErrors.set(new Map([...this.downloadErrors()].filter(([item]) => item !== id)));
    this.knowledgeApi
      .downloadFile(id)
      .pipe(
        finalize(() =>
          this.downloadingIds.set(
            new Set([...this.downloadingIds()].filter((item) => item !== id)),
          ),
        ),
      )
      .subscribe({
        next: (response) => saveDownloadedFile(response),
        error: (error: unknown) => {
          if (isApiError(error) && error.status === 404)
            this.unavailableIds.set(new Set(this.unavailableIds()).add(id));
          else if (isApiError(error))
            this.downloadErrors.set(new Map(this.downloadErrors()).set(id, error));
        },
      });
  }

  protected onFilterChange(): void {
    this.store.setFilter({
      categoryId: this.categoryFilter() || undefined,
      status: (this.statusFilter() || undefined) as KnowledgeItemStatus | undefined,
      tag: this.tagFilter() || undefined,
    });
  }

  /** The name from the catalog, or the API's own word for a value this app has no name for. */
  protected nameOf(key: string | null, fallback: string): string {
    return key ? this.locale.translate(key) : fallback;
  }

  protected errorKey(error: ApiError): string {
    return errorMessageKey(error);
  }
}
