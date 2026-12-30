import { provideZonelessChangeDetection } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideTransloco } from '@jsverse/transloco';
import { HttpResponse } from '@angular/common/http';
import { of, throwError } from 'rxjs';
import { LocaleService } from '../../../core/i18n/locale.service';
import { ApiService } from '../../../core/api/api.service';
import { PermissionsService } from '../../../core/authz/permissions.service';
import { i18nConfig } from '../../../core/i18n/i18n.providers';
import { provideRouter } from '@angular/router';
import { Message } from '../../../core/api/tenant-api.models';
import { provideTenantStore } from '../../../core/state/testing/tenant-store.testing';
import { ConversationThreadComponent } from './conversation-thread.component';

class EmptyCatalogLoader {
  getTranslation() {
    return of({});
  }
}

const citedMessage = {
  id: 'message-1',
  kind: 'ai',
  sender: { type: 'member', displayName: 'Assistant' },
  loggedBy: null,
  body: 'See the policy.',
  createdAt: '2026-01-01T00:00:00Z',
  attachments: [],
  citations: [
    {
      knowledgeItemId: 'doc-1',
      itemTitle: 'Refund policy',
      passageText: '30 days',
      relevanceScore: 0.9,
      itemAvailable: true,
      itemType: 'document',
    },
  ],
} as unknown as Message;

describe('ConversationThreadComponent', () => {
  const getFile = vi.fn();
  let allowed: boolean;

  beforeEach(() => {
    getFile.mockReset();
    allowed = false;
    TestBed.configureTestingModule({
      imports: [ConversationThreadComponent],
      providers: [
        provideZonelessChangeDetection(),
        provideTransloco({
          config: i18nConfig({ prodMode: true }),
          loader: EmptyCatalogLoader as never,
        }),
        { provide: LocaleService, useValue: { formatLocale: () => 'en' } },
        { provide: ApiService, useValue: { getFile } },
        {
          provide: PermissionsService,
          useValue: {
            has: (permission: string) => allowed && permission === 'knowledge_base.view',
          },
        },
        provideRouter([]),
        provideTenantStore(),
      ],
    });
  });

  function renderCitation() {
    const fixture = TestBed.createComponent(ConversationThreadComponent);
    fixture.componentRef.setInput('messages', [citedMessage]);
    fixture.componentRef.setInput('conversationId', 'conversation-1');
    fixture.detectChanges();
    const element = fixture.nativeElement as HTMLElement;
    const button = () => element.querySelector<HTMLButtonElement>('.citation-download');
    const download = () => {
      button()!.click();
      fixture.detectChanges();
    };
    return { element, button, download };
  }

  it('offers no download without knowledge_base.view', () => {
    expect(renderCitation().button()).toBeNull();
  });

  it('downloads the cited document', () => {
    allowed = true;
    const save = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:file');
    vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => undefined);
    vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => undefined);
    getFile.mockReturnValue(of(new HttpResponse({ body: new Blob(['x']) })));
    const view = renderCitation();

    view.button()!.dispatchEvent(new MouseEvent('click'));

    expect(getFile).toHaveBeenCalledWith('tenant/knowledge/items/doc-1/file');
    expect(save).toHaveBeenCalled();
    vi.restoreAllMocks();
  });

  it('says the file is unavailable on a 404', () => {
    allowed = true;
    getFile.mockReturnValue(throwError(() => ({ code: 'not_found', message: '', status: 404 })));
    const view = renderCitation();

    view.download();

    expect(view.element.querySelector('[role="status"]')).not.toBeNull();
    expect(view.element.querySelector('[role="alert"]')).toBeNull();
    expect(view.button()!.disabled).toBe(false);
  });

  it('shows another failure as an error with its reference, not as unavailable', () => {
    allowed = true;
    getFile.mockReturnValue(
      throwError(() => ({ code: 'internal_error', message: '', status: 500, requestId: 'req_1' })),
    );
    const view = renderCitation();

    view.download();

    expect(view.element.querySelector('[role="alert"]')).not.toBeNull();
    expect(view.element.querySelector('[role="status"]')).toBeNull();
    expect(view.element.querySelector('app-error-reference')).not.toBeNull();
  });

  it('shows the thinking indicator without a blank bubble for an empty guard marker delta', () => {
    const fixture = TestBed.createComponent(ConversationThreadComponent);
    fixture.componentRef.setInput('messages', []);
    fixture.componentRef.setInput('conversationId', 'conversation-1');
    fixture.componentRef.setInput('activeGeneration', {
      generationId: 'generation-1',
      phase: 'streaming',
      buffer: '',
    });
    fixture.detectChanges();

    expect(fixture.nativeElement.querySelector('.ai-streaming')).toBeNull();
    expect(fixture.nativeElement.querySelector('app-ai-thinking-indicator')).not.toBeNull();
  });

  it('renders a streaming bubble after non-empty reply text arrives', () => {
    const fixture = TestBed.createComponent(ConversationThreadComponent);
    fixture.componentRef.setInput('messages', []);
    fixture.componentRef.setInput('conversationId', 'conversation-1');
    fixture.componentRef.setInput('activeGeneration', {
      generationId: 'generation-1',
      phase: 'streaming',
      buffer: 'Reply text',
    });
    fixture.detectChanges();

    expect(fixture.nativeElement.querySelector('.ai-streaming p')?.textContent.trim()).toBe(
      'Reply text',
    );
  });
});
