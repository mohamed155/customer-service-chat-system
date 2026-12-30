import { provideZonelessChangeDetection } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { ActivatedRoute, convertToParamMap } from '@angular/router';
import { provideTaiga } from '@taiga-ui/core';
import { of, Subject } from 'rxjs';
import { HttpResponse } from '@angular/common/http';
import { ArticleDetailComponent } from './article-detail.component';
import { KnowledgeApiService } from './knowledge-api.service';
import { PermissionsService } from '../../../core/authz/permissions.service';
import { KnowledgeItemDetail } from '../../../core/api/knowledge.models';

describe('ArticleDetailComponent', () => {
  let mockApi: {
    listItems: ReturnType<typeof vi.fn>;
    getItem: ReturnType<typeof vi.fn>;
    createItem: ReturnType<typeof vi.fn>;
    updateItem: ReturnType<typeof vi.fn>;
    setStatus: ReturnType<typeof vi.fn>;
    listCategories: ReturnType<typeof vi.fn>;
    createCategory: ReturnType<typeof vi.fn>;
    renameCategory: ReturnType<typeof vi.fn>;
    deleteCategory: ReturnType<typeof vi.fn>;
    reindex: ReturnType<typeof vi.fn>;
    downloadFile: ReturnType<typeof vi.fn>;
  };
  let permissions: { has: ReturnType<typeof vi.fn> };

  function mockDetailWithStatus(status: KnowledgeItemDetail['status']): KnowledgeItemDetail {
    return {
      id: 'kb-1',
      itemType: 'article',
      title: 'Returns policy',
      status,
      categoryId: 'cat-1',
      categoryName: 'Orders',
      createdByDisplay: 'Alice',
      createdAt: '2026-07-01T00:00:00Z',
      updatedAt: '2026-07-10T00:00:00Z',
      tags: ['returns', 'policy'],
      body: '<p>Return rules for all orders.</p>',
      source: 'authored',
      createdByUserId: 'user-1',
      document: null,
      indexStatus: { status: 'indexed', chunkCount: 12 },
    };
  }

  function mockDocumentDetail(): KnowledgeItemDetail {
    return {
      ...mockDetailWithStatus('published'),
      itemType: 'document',
      document: {
        originalFilename: 'returns.pdf',
        contentType: 'application/pdf',
        sizeBytes: 128,
        createdAt: '2026-07-01T00:00:00Z',
      },
    };
  }

  async function createFixture(detail: KnowledgeItemDetail) {
    mockApi.getItem = vi.fn(() => of({ data: detail }));
    await TestBed.configureTestingModule({
      imports: [ArticleDetailComponent],
      providers: [
        provideTaiga(),
        provideZonelessChangeDetection(),
        {
          provide: ActivatedRoute,
          useValue: { snapshot: { paramMap: convertToParamMap({ id: 'kb-1' }) } },
        },
        { provide: KnowledgeApiService, useValue: mockApi },
        { provide: PermissionsService, useValue: permissions },
      ],
    }).compileComponents();
    return TestBed.createComponent(ArticleDetailComponent);
  }

  beforeEach(() => {
    mockApi = {
      listItems: vi.fn(),
      getItem: vi.fn(),
      createItem: vi.fn(),
      updateItem: vi.fn(),
      setStatus: vi.fn(),
      listCategories: vi.fn(() => of({ data: [] })),
      createCategory: vi.fn(),
      renameCategory: vi.fn(),
      deleteCategory: vi.fn(),
      reindex: vi.fn(),
      downloadFile: vi.fn(),
    };
    mockApi.listItems.mockReturnValue(new Subject());
    permissions = { has: vi.fn() };
  });

  it('renders article detail', async () => {
    permissions.has.mockReturnValue(true);
    const fixture = await createFixture(mockDetailWithStatus('published'));
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('Returns policy');
    });
  });

  it('downloads the source with its original filename for a permitted document', async () => {
    permissions.has.mockReturnValue(true);
    vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:download');
    vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => undefined);
    mockApi.downloadFile.mockReturnValue(of(new HttpResponse({ body: new Blob(['pdf']) })));
    const fixture = await createFixture(mockDocumentDetail());
    fixture.detectChanges();
    const button = (fixture.nativeElement as HTMLElement).querySelector<HTMLButtonElement>(
      '[aria-label="Download source file: Returns policy"]',
    );
    expect(button).toBeTruthy();
    button?.click();
    expect(mockApi.downloadFile).toHaveBeenCalledWith('kb-1');
    fixture.destroy();
  });

  it('shows file unavailable when the document endpoint returns 404', async () => {
    permissions.has.mockReturnValue(true);
    const response = new Subject<never>();
    mockApi.downloadFile.mockReturnValue(response);
    const fixture = await createFixture(mockDocumentDetail());
    fixture.detectChanges();
    (fixture.nativeElement as HTMLElement)
      .querySelector<HTMLButtonElement>('[aria-label="Download source file: Returns policy"]')
      ?.click();
    response.error({ code: 'not_found', status: 404 });
    fixture.detectChanges();
    expect((fixture.nativeElement as HTMLElement).textContent).toContain('File unavailable');
  });

  it('shows a mapped message and request reference for other download errors', async () => {
    permissions.has.mockReturnValue(true);
    const response = new Subject<never>();
    mockApi.downloadFile.mockReturnValue(response);
    const fixture = await createFixture(mockDocumentDetail());
    fixture.detectChanges();
    (fixture.nativeElement as HTMLElement)
      .querySelector<HTMLButtonElement>('[aria-label="Download source file: Returns policy"]')
      ?.click();
    response.error({
      code: 'internal_error',
      status: 500,
      requestId: 'req_0197f2b4-53a1-7cc3-9d2e-1a2b3c4d5e6f',
    });
    fixture.detectChanges();
    expect((fixture.nativeElement as HTMLElement).textContent).toContain(
      'The service is temporarily unavailable. Please try again.',
    );
    expect(fixture.nativeElement.querySelector('[data-testid="reference"]')?.textContent).toBe(
      '3c4d5e6f',
    );
  });

  it('hides document download without knowledge view permission', async () => {
    permissions.has.mockReturnValue(false);
    const fixture = await createFixture(mockDocumentDetail());
    fixture.detectChanges();
    expect(
      (fixture.nativeElement as HTMLElement).querySelector('button[aria-label*="Download source"]'),
    ).toBeFalsy();
  });

  describe('status actions for manage user', () => {
    beforeEach(() => {
      permissions.has.mockImplementation((p: string) => p === 'knowledge_base.manage');
    });

    it('shows Publish button when status is draft', async () => {
      const fixture = await createFixture(mockDetailWithStatus('draft'));
      fixture.detectChanges();

      await vi.waitFor(() => {
        fixture.detectChanges();
        const btn = fixture.nativeElement.querySelector('button');
        expect(btn?.textContent).toContain('Publish');
      });
    });

    it('shows Archive button when status is published', async () => {
      const fixture = await createFixture(mockDetailWithStatus('published'));
      fixture.detectChanges();

      await vi.waitFor(() => {
        fixture.detectChanges();
        expect(fixture.nativeElement.textContent).toContain('Archive');
      });
    });

    it('shows Restore button when status is archived', async () => {
      const fixture = await createFixture(mockDetailWithStatus('archived'));
      fixture.detectChanges();

      await vi.waitFor(() => {
        fixture.detectChanges();
        expect(fixture.nativeElement.textContent).toContain('Restore');
      });
    });
  });

  it('hides status actions for view-only user', async () => {
    permissions.has.mockReturnValue(false);
    const fixture = await createFixture(mockDetailWithStatus('draft'));
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).not.toContain('Publish');
      expect(fixture.nativeElement.textContent).not.toContain('Archive');
      expect(fixture.nativeElement.textContent).not.toContain('Restore');
    });
  });

  it('shows index status badge', async () => {
    permissions.has.mockReturnValue(true);
    const fixture = await createFixture(mockDetailWithStatus('published'));
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      const badge = (fixture.nativeElement as HTMLElement).querySelector('app-index-status-badge');
      expect(badge).toBeTruthy();
      expect(badge?.textContent).toContain('Indexed');
    });
  });

  it('shows re-index button for manage user on published item', async () => {
    permissions.has.mockReturnValue(true);
    const fixture = await createFixture(mockDetailWithStatus('published'));
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      const buttons = (fixture.nativeElement as HTMLElement).querySelectorAll('button');
      const reindexBtn = Array.from(buttons).find((b) => b.textContent?.includes('Re-index'));
      expect(reindexBtn).toBeTruthy();
    });
  });

  it('hides re-index button for view-only user', async () => {
    permissions.has.mockReturnValue(false);
    const fixture = await createFixture(mockDetailWithStatus('published'));
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      const buttons = (fixture.nativeElement as HTMLElement).querySelectorAll('button');
      const reindexBtn = Array.from(buttons).find((b) => b.textContent?.includes('Re-index'));
      expect(reindexBtn).toBeFalsy();
    });
  });

  it('disables re-index button for draft/archived items', async () => {
    permissions.has.mockReturnValue(true);
    const fixture = await createFixture(mockDetailWithStatus('draft'));
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      const buttons = (fixture.nativeElement as HTMLElement).querySelectorAll('button');
      const reindexBtn = Array.from(buttons).find((b) => b.textContent?.includes('Re-index')) as
        HTMLButtonElement | undefined;
      expect(reindexBtn?.disabled).toBe(true);
    });
  });

  it('surfaces server error on rejected publish', async () => {
    permissions.has.mockReturnValue(true);
    const errSubject = new Subject<{
      data: { id: string; status: string; changed: boolean; updatedAt: string };
    }>();
    mockApi.setStatus.mockReturnValue(errSubject);
    const fixture = await createFixture(mockDetailWithStatus('draft'));
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      const btn = fixture.nativeElement.querySelector('button');
      expect(btn?.textContent).toContain('Publish');
    });

    btnClick(fixture, 'Publish');

    errSubject.error({
      message: 'Cannot publish without body',
      code: 'validation_failed',
      status: 422,
      requestId: 'req_0197f2b4-53a1-7cc3-9d2e-1a2b3c4d5e6f',
    });
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain(
        'An article needs content before it can be published.',
      );
      expect(fixture.nativeElement.textContent).not.toContain('Cannot publish without body');
      expect(fixture.nativeElement.querySelector('[data-testid="reference"]')?.textContent).toBe(
        '3c4d5e6f',
      );
    });
  });

  function btnClick(fixture: ReturnType<typeof TestBed.createComponent>, label: string) {
    const buttons = fixture.nativeElement.querySelectorAll('button');
    for (const btn of buttons) {
      if (btn.textContent?.trim().includes(label)) {
        btn.click();
        break;
      }
    }
  }
});
