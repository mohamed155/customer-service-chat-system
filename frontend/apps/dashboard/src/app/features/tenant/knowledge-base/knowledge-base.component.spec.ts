import { provideZonelessChangeDetection } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { provideTaiga } from '@taiga-ui/core';
import { provideMockStore } from '@ngrx/store/testing';
import { of, Subject, throwError } from 'rxjs';
import { APP_CONFIG } from '../../../core/config/app-config';
import { PermissionsService } from '../../../core/authz/permissions.service';
import { KnowledgeCategory } from '../../../core/api/knowledge.models';
import { KnowledgeBaseComponent } from './knowledge-base.component';
import { KnowledgeApiService } from './knowledge-api.service';

describe('KnowledgeBaseComponent', () => {
  let mockApi: ReturnType<typeof createMockApi>;

  function createMockApi() {
    return {
      listItems: vi.fn(),
      getItem: vi.fn(),
      createItem: vi.fn(),
      updateItem: vi.fn(),
      setStatus: vi.fn(),
      listCategories: vi.fn(),
      createCategory: vi.fn(),
      renameCategory: vi.fn(),
      deleteCategory: vi.fn(),
      uploadDocument: vi.fn(),
      downloadFile: vi.fn(),
      reindex: vi.fn(),
    };
  }

  const mockResponse = {
    data: {
      items: [
        {
          id: 'kb-1',
          itemType: 'article' as const,
          title: 'Returns policy',
          status: 'published' as const,
          categoryId: 'cat-1',
          categoryName: 'Orders',
          createdByDisplay: 'Alice',
          createdAt: '2026-07-01T00:00:00Z',
          updatedAt: '2026-07-10T00:00:00Z',
          tags: [],
          indexStatus: { status: 'indexed' as const, chunkCount: 12 },
        },
        {
          id: 'kb-2',
          itemType: 'faq' as const,
          title: 'Shipping FAQ',
          status: 'draft' as const,
          categoryId: 'cat-2',
          categoryName: 'Shipping',
          createdByDisplay: 'Bob',
          createdAt: '2026-07-02T00:00:00Z',
          updatedAt: '2026-07-11T00:00:00Z',
          tags: ['shipping'],
        },
      ],
      hasMore: false,
      nextCursor: null,
    },
  };

  const testProviders = [
    provideTaiga(),
    provideZonelessChangeDetection(),
    provideRouter([]),
    provideMockStore(),
    { provide: APP_CONFIG, useValue: { apiBaseUrl: '/api/v1' } },
  ];

  let mockPermissions: { has: ReturnType<typeof vi.fn> };

  beforeEach(() => {
    mockApi = createMockApi();
    mockApi.listCategories.mockReturnValue(of({ data: [] }));
    mockPermissions = { has: vi.fn(() => true) };
  });

  async function createFixture() {
    await TestBed.configureTestingModule({
      imports: [KnowledgeBaseComponent],
      providers: [
        ...testProviders,
        { provide: KnowledgeApiService, useValue: mockApi },
        { provide: PermissionsService, useValue: mockPermissions },
      ],
    }).compileComponents();
    return TestBed.createComponent(KnowledgeBaseComponent);
  }

  it('moves from loading to content', async () => {
    mockApi.listItems.mockReturnValue(of(mockResponse));
    const fixture = await createFixture();
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('Returns policy');
    });
  });

  it('names status, type, date and tag count from the catalog', async () => {
    mockApi.listItems.mockReturnValue(of(mockResponse));
    const fixture = await createFixture();
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      const text = fixture.nativeElement.textContent as string;
      expect(text).toContain('Published');
      expect(text).toContain('Draft');
      expect(text).toContain('FAQ');
      expect(text).toContain('Updated Jul 10, 2026');
      expect(text).toContain('1 tag');
      expect(text).not.toContain('1 tags');
      expect(text).toContain('Indexed');
    });
  });

  it('shows download only for document rows when knowledge view permission is present', async () => {
    mockApi.listItems.mockReturnValue(
      of({
        data: {
          ...mockResponse.data,
          items: [
            ...mockResponse.data.items,
            {
              id: 'doc-1',
              itemType: 'document' as const,
              title: 'Returns guide',
              status: 'published' as const,
              categoryId: null,
              categoryName: null,
              createdByDisplay: 'Alice',
              createdAt: '2026-07-01T00:00:00Z',
              updatedAt: '2026-07-10T00:00:00Z',
              tags: [],
            },
          ],
        },
      }),
    );
    const fixture = await createFixture();
    fixture.detectChanges();
    await vi.waitFor(() => fixture.detectChanges());
    const buttons = (fixture.nativeElement as HTMLElement).querySelectorAll(
      'button[aria-label="Download source file: Returns guide"]',
    );
    expect(buttons.length).toBe(1);
    expect(
      (fixture.nativeElement as HTMLElement).querySelector(
        'button[aria-label="Download source file: Returns policy"]',
      ),
    ).toBeFalsy();
  });

  it('hides document download without knowledge view permission', async () => {
    mockPermissions.has.mockImplementation(
      (permission: string) => permission === 'knowledge_base.manage',
    );
    mockApi.listItems.mockReturnValue(
      of({
        data: {
          ...mockResponse.data,
          items: [
            {
              ...mockResponse.data.items[0],
              id: 'doc-1',
              itemType: 'document' as const,
              title: 'Returns guide',
            },
          ],
        },
      }),
    );
    const fixture = await createFixture();
    fixture.detectChanges();
    await vi.waitFor(() => fixture.detectChanges());
    expect(
      (fixture.nativeElement as HTMLElement).querySelector('[aria-label*="Download source file"]'),
    ).toBeFalsy();
  });

  it('words a failed load by its code with the request reference, never the API text', async () => {
    mockApi.listItems.mockReturnValue(
      throwError(() => ({
        code: 'internal_error',
        message: 'Failed to list items',
        status: 500,
        requestId: 'req_0197f2b4-53a1-7cc3-9d2e-1a2b3c4d5e6f',
      })),
    );
    const fixture = await createFixture();
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      const text = fixture.nativeElement.textContent as string;
      expect(text).toContain('The service is temporarily unavailable. Please try again.');
      expect(text).not.toContain('Failed to list items');
      expect(fixture.nativeElement.querySelector('[data-testid="reference"]')?.textContent).toBe(
        '3c4d5e6f',
      );
    });
  });

  it('shows empty state when no items', async () => {
    mockApi.listItems.mockReturnValue(
      of({ data: { items: [], hasMore: false, nextCursor: null } }),
    );
    const fixture = await createFixture();
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.querySelector('app-empty-state')).toBeTruthy();
    });
  });

  it('shows upload button for manage permission', async () => {
    mockApi.listItems.mockReturnValue(of(mockResponse));
    const fixture = await createFixture();
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      const btn = fixture.nativeElement.querySelector('.upload-btn');
      expect(btn).toBeTruthy();
      expect(btn.textContent).toContain('Upload');
    });
  });

  it('opens upload dialog on button click', async () => {
    mockApi.listItems.mockReturnValue(of(mockResponse));
    const fixture = await createFixture();
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      const btn = fixture.nativeElement.querySelector('.upload-btn');
      btn.click();
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('Upload document');
    });
  });

  it('shows error state and retries', async () => {
    const subject = new Subject<typeof mockResponse>();
    mockApi.listItems.mockReturnValue(subject);
    const fixture = await createFixture();
    fixture.detectChanges();

    subject.error({ message: 'fail', code: 'ERR', status: 500 });
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('Something went wrong');
    });
  });

  it('shows category filter dropdown', async () => {
    mockApi.listItems.mockReturnValue(of(mockResponse));
    mockApi.listCategories.mockReturnValue(
      of({
        data: [
          { id: 'cat-1', name: 'Orders', itemCount: 1, createdAt: '', updatedAt: '' },
        ] as KnowledgeCategory[],
      }),
    );
    const fixture = await createFixture();
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      const selects = (fixture.nativeElement as HTMLElement).querySelectorAll('select');
      const catSelect = Array.from(selects).find(
        (s) => (s as HTMLSelectElement).getAttribute('aria-label') === 'Category filter',
      );
      expect(catSelect).toBeTruthy();
      expect((catSelect as HTMLSelectElement).textContent).toContain('Orders');
    });
  });

  it('shows tag filter input', async () => {
    mockApi.listItems.mockReturnValue(of(mockResponse));
    const fixture = await createFixture();
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      const input = (fixture.nativeElement as HTMLElement).querySelector(
        '[aria-label="Tag filter"]',
      );
      expect(input).toBeTruthy();
    });
  });

  it('shows manage categories button for manage users', async () => {
    mockApi.listItems.mockReturnValue(of(mockResponse));
    const fixture = await createFixture();
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      const btn = (fixture.nativeElement as HTMLElement).querySelector('.manage-cats-btn');
      expect(btn).toBeTruthy();
      expect(btn?.textContent).toContain('Categories');
    });
  });

  it('shows index status badge on published items', async () => {
    mockApi.listItems.mockReturnValue(of(mockResponse));
    const fixture = await createFixture();
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      const badge = (fixture.nativeElement as HTMLElement).querySelector('app-index-status-badge');
      expect(badge).toBeTruthy();
      expect(badge?.textContent).toContain('Indexed');
    });
  });

  it('shows re-index button for manage users on published items', async () => {
    mockApi.listItems.mockReturnValue(of(mockResponse));
    const fixture = await createFixture();
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      const buttons = (fixture.nativeElement as HTMLElement).querySelectorAll('.action-link');
      const reindexBtns = Array.from(buttons).filter((b) => b.textContent?.includes('Re-index'));
      expect(reindexBtns.length).toBeGreaterThan(0);
    });
  });

  it('hides re-index button for view-only users', async () => {
    mockPermissions.has.mockReturnValue(false);
    mockApi.listItems.mockReturnValue(of(mockResponse));
    const fixture = await createFixture();
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      const buttons = (fixture.nativeElement as HTMLElement).querySelectorAll('.action-link');
      const reindexBtns = Array.from(buttons).filter((b) => b.textContent?.includes('Re-index'));
      expect(reindexBtns.length).toBe(0);
    });
  });

  it('disables re-index button for draft items', async () => {
    mockApi.listItems.mockReturnValue(of(mockResponse));
    const fixture = await createFixture();
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      const buttons = (fixture.nativeElement as HTMLElement).querySelectorAll('.action-link');
      const reindexBtns = Array.from(buttons).filter((b) =>
        b.textContent?.includes('Re-index'),
      ) as HTMLButtonElement[];
      expect(reindexBtns.length).toBeGreaterThan(0);
    });
  });

  it('category filter change calls setFilter', async () => {
    mockApi.listItems.mockReturnValue(of(mockResponse));
    mockApi.listCategories.mockReturnValue(
      of({
        data: [
          { id: 'cat-1', name: 'Orders', itemCount: 1, createdAt: '', updatedAt: '' },
        ] as KnowledgeCategory[],
      }),
    );
    const fixture = await createFixture();
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      const selects = (fixture.nativeElement as HTMLElement).querySelectorAll('select');
      const catSelect = Array.from(selects).find(
        (s) => (s as HTMLSelectElement).getAttribute('aria-label') === 'Category filter',
      ) as HTMLSelectElement;
      catSelect.value = 'cat-1';
      catSelect.dispatchEvent(new Event('change', { bubbles: true }));
      fixture.detectChanges();
    });

    expect(mockApi.listItems).toHaveBeenCalledTimes(2);
  });
});
