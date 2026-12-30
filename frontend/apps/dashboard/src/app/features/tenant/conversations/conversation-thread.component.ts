import {
  ChangeDetectionStrategy,
  Component,
  computed,
  effect,
  inject,
  input,
  output,
  signal,
} from '@angular/core';
import { MessageAttachmentComponent } from './message-attachment.component';
import { AvatarComponent } from '../../../shared/components/avatar/avatar.component';
import { CitationListComponent } from '../../../shared/components/citation-list/citation-list.component';
import { LoadingStateComponent } from '../../../shared/components/loading-state/loading-state.component';
import { ToolApprovalCardComponent } from '../../../shared/components/tool-approval-card/tool-approval-card.component';
import { ToolTimelineEntryComponent } from '../../../shared/components/tool-timeline-entry/tool-timeline-entry.component';
import { Message, ToolRequest } from '../../../core/api/tenant-api.models';
import { ActiveGeneration } from './conversation-detail.store';
import { AiThinkingIndicatorComponent } from '../../../shared/components/ai/ai-thinking-indicator/ai-thinking-indicator.component';
import { AiConfidenceBadgeComponent } from '../../../shared/components/ai-confidence-badge/ai-confidence-badge.component';
import { LocaleDatePipe } from '../../../core/i18n/format';
import { TranslocoPipe, provideTranslocoScope } from '@jsverse/transloco';
import { ApiService } from '../../../core/api/api.service';
import { PermissionsService } from '../../../core/authz/permissions.service';
import { saveDownloadedFile } from '../../../core/api/file-download';
import { isApiError } from '../../../core/errors/api-error';
import { ApiError } from '../../../core/api/api.models';
import { finalize } from 'rxjs';
import { onTenantChange } from '../../../core/state/tenant-scope';

type TimelineItem = { kind: 'message'; message: Message } | { kind: 'tool'; tool: ToolRequest };

@Component({
  selector: 'app-conversation-thread',
  providers: [provideTranslocoScope('conversations')],
  imports: [
    MessageAttachmentComponent,
    AvatarComponent,
    CitationListComponent,
    LoadingStateComponent,
    AiThinkingIndicatorComponent,
    AiConfidenceBadgeComponent,
    ToolTimelineEntryComponent,
    ToolApprovalCardComponent,
    TranslocoPipe,
    LocaleDatePipe,
  ],
  templateUrl: './conversation-thread.component.html',
  styles: [
    `
      :host {
        min-height: 0;
        display: block;
        overflow-y: auto;
        background: var(--app-panel);
      }
      .messages {
        min-height: 0;
        display: grid;
        align-content: start;
        gap: var(--app-space-4);
        padding: var(--app-space-5);
      }
      .load-older-wrap {
        display: flex;
        justify-content: center;
        padding-bottom: var(--app-space-3);
      }
      .load-older-btn {
        height: 34px;
        padding: 0 var(--app-space-4);
        border: 1px solid var(--app-border);
        border-radius: 999px;
        background: var(--app-panel);
        color: var(--app-text-2);
        font-weight: 600;
        font-size: var(--app-font-sm);
        cursor: pointer;
      }
      .load-older-btn:hover {
        background: var(--app-panel-2);
        color: var(--app-text);
      }
      article {
        display: flex;
        gap: var(--app-space-3);
        max-width: 82%;
      }
      article.member {
        justify-self: end;
        flex-direction: row-reverse;
      }
      article.note-message {
        max-width: 100%;
        justify-self: center;
      }
      article.ai-streaming .bubble {
        background: var(--app-accent-soft);
        border-color: var(--app-accent);
        opacity: 0.85;
      }
      article.note-message .bubble {
        background: var(--app-amber-soft);
        border-color: transparent;
      }
      .bubble {
        padding: var(--app-space-3);
        border: 1px solid var(--app-border);
        border-radius: var(--app-radius-lg);
        background: var(--app-panel-2);
        min-width: 0;
      }
      .member .bubble {
        background: var(--app-accent-soft);
        border-color: transparent;
      }
      .bubble-header {
        display: flex;
        align-items: center;
        gap: var(--app-space-2);
        margin-bottom: 6px;
      }
      .sender-name {
        color: var(--app-text);
        font-size: var(--app-font-xs);
        font-weight: 700;
      }
      .message-time {
        color: var(--app-text-3);
        font-size: var(--app-font-xs);
      }
      .note-badge {
        display: inline-flex;
        padding: 0 6px;
        border-radius: 999px;
        background: var(--app-amber);
        color: var(--app-amber-ink);
        font-size: 10px;
        font-weight: 700;
        text-transform: uppercase;
        letter-spacing: 0.04em;
      }
      p {
        margin: 0;
        color: var(--app-text);
        font-size: var(--app-font-sm);
        line-height: 1.55;
        white-space: pre-wrap;
        word-break: break-word;
      }
      .delivery-status {
        display: inline-flex;
        align-items: center;
        margin-inline-start: var(--app-space-2);
        font-size: var(--app-font-xs);
        color: var(--app-text-3);
      }
      .status-read {
        color: var(--app-accent-strong);
      }
      .failed-icon {
        color: var(--app-red-text);
        cursor: help;
      }
      .empty-timeline {
        display: grid;
        place-items: center;
        padding: var(--app-space-8);
        color: var(--app-text-3);
        font-size: var(--app-font-sm);
      }
      @media (max-width: 768px) {
        article {
          max-width: 100%;
        }
      }
    `,
  ],
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class ConversationThreadComponent {
  readonly messages = input.required<readonly Message[]>();
  readonly conversationId = input.required<string>();
  readonly loading = input(false);
  readonly hasMore = input(false);
  readonly activeGeneration = input<ActiveGeneration | null>(null);
  readonly toolActivity = input<Record<string, ToolRequest>>({});
  readonly loadOlder = output<void>();
  private readonly api = inject(ApiService);
  private readonly permissions = inject(PermissionsService);
  protected readonly canDownload = computed(() => this.permissions.has('knowledge_base.view'));
  protected readonly busyIds = signal<ReadonlySet<string>>(new Set());
  protected readonly unavailableIds = signal<ReadonlySet<string>>(new Set());
  protected readonly downloadErrors = signal<ReadonlyMap<string, ApiError>>(new Map());

  constructor() {
    onTenantChange(() => this.clearDownloads());
    let previousConversation: string | undefined;
    effect(() => {
      const current = this.conversationId();
      if (previousConversation !== undefined && current !== previousConversation)
        this.clearDownloads();
      previousConversation = current;
    });
  }

  protected downloadFile(id: string): void {
    if (!this.canDownload() || this.busyIds().has(id)) return;
    const citation = this.messages()
      .flatMap((message) => message.citations ?? [])
      .find((item) => item.knowledgeItemId === id);
    if (!citation || !citation.itemAvailable || citation.itemType !== 'document') return;
    this.busyIds.set(new Set(this.busyIds()).add(id));
    this.unavailableIds.set(new Set([...this.unavailableIds()].filter((item) => item !== id)));
    this.downloadErrors.set(new Map([...this.downloadErrors()].filter(([item]) => item !== id)));
    this.api
      .getFile(`tenant/knowledge/items/${id}/file`)
      .pipe(
        finalize(() => {
          this.busyIds.set(new Set([...this.busyIds()].filter((item) => item !== id)));
        }),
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

  private clearDownloads(): void {
    this.busyIds.set(new Set());
    this.unavailableIds.set(new Set());
    this.downloadErrors.set(new Map());
  }

  protected readonly timelineEntries = computed<TimelineItem[]>(() => {
    const msgs = this.messages();
    const tools = Object.values(this.toolActivity());
    const all: TimelineItem[] = [
      ...msgs.map((m) => ({ kind: 'message' as const, message: m })),
      ...tools.map((t) => ({ kind: 'tool' as const, tool: t })),
    ];
    all.sort((a, b) => {
      const aTime = new Date(
        a.kind === 'message' ? a.message.createdAt : a.tool.createdAt,
      ).getTime();
      const bTime = new Date(
        b.kind === 'message' ? b.message.createdAt : b.tool.createdAt,
      ).getTime();
      const diff = aTime - bTime;
      if (diff !== 0) return diff;
      if (a.kind === 'tool' && b.kind === 'tool') {
        return a.tool.chainIndex - b.tool.chainIndex;
      }
      return a.kind === 'tool' ? -1 : 1;
    });
    return all;
  });

  protected senderClass(message: Message): string {
    return message.sender.type;
  }

  protected avatarInitials(message: Message): string {
    if (message.kind === 'note') return 'NN';
    return message.sender.displayName
      .split(' ')
      .map((p) => p[0])
      .join('')
      .toUpperCase()
      .slice(0, 2);
  }
}
