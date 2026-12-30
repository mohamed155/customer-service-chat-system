import { HttpContext } from '@angular/common/http';
import { TestBed } from '@angular/core/testing';
import { firstValueFrom, of } from 'rxjs';
import type { components } from '../../../core/api/generated/api';
import { APP_CONFIG } from '../../../core/config/app-config';
import { ApiService } from '../../../core/api/api.service';
import { HTTP_TIMEOUT_MS } from '../../../core/http/http-resilience';
import { KnowledgeApiService } from './knowledge-api.service';

type Schemas = components['schemas'];

const indexStatus: Schemas['IndexStatusDto'] = { status: 'indexed', chunkCount: 2 };
const summary: Schemas['KnowledgeItemSummaryDto'] = {
  id: 'item-1',
  itemType: 'article',
  title: 'Test item',
  status: 'published',
  categoryId: null,
  categoryName: null,
  createdByDisplay: 'Alice',
  createdAt: '2026-07-01T00:00:00Z',
  updatedAt: '2026-07-02T00:00:00Z',
  tags: ['test'],
  indexStatus,
};
const detail: Schemas['KnowledgeItemDetailDto'] = {
  ...summary,
  body: '<p>Body</p>',
  source: 'authored',
  createdByUserId: 'user-1',
  document: null,
};
const category: Schemas['KnowledgeCategoryDto'] = {
  id: 'category-1',
  name: 'General',
  itemCount: 2,
  createdAt: '2026-07-01T00:00:00Z',
  updatedAt: '2026-07-02T00:00:00Z',
};

describe('KnowledgeApiService', () => {
  let service: KnowledgeApiService;
  let api: {
    get: ReturnType<typeof vi.fn>;
    getFile: ReturnType<typeof vi.fn>;
    post: ReturnType<typeof vi.fn>;
    patch: ReturnType<typeof vi.fn>;
    delete: ReturnType<typeof vi.fn>;
  };

  beforeEach(() => {
    api = { get: vi.fn(), getFile: vi.fn(), post: vi.fn(), patch: vi.fn(), delete: vi.fn() };
    TestBed.configureTestingModule({
      providers: [
        KnowledgeApiService,
        { provide: ApiService, useValue: api },
        { provide: APP_CONFIG, useValue: { apiBaseUrl: '/api/v1' } },
      ],
    });
    service = TestBed.inject(KnowledgeApiService);
  });

  it('downloads a file through the authenticated API service', async () => {
    const response = { body: new Blob(['source']) };
    api.getFile.mockReturnValue(of(response));
    expect(await firstValueFrom(service.downloadFile('doc-1'))).toBe(response);
    expect(api.getFile).toHaveBeenCalledWith('tenant/knowledge/items/doc-1/file');
  });

  it('maps the list response, keeps the request ID, and sends the contract query params', async () => {
    const wire: Schemas['ItemListResponse'] = {
      items: [summary],
      hasMore: true,
      nextCursor: 'next',
    };
    api.get.mockReturnValue(of({ data: wire, requestId: 'req-list' }));
    const result = await firstValueFrom(
      service.listItems(
        { type: 'article', status: 'published', categoryId: 'category-1', tag: 'test', q: 'item' },
        'prior',
      ),
    );
    const params = api.get.mock.calls[0][1];
    expect(api.get).toHaveBeenCalledWith('tenant/knowledge/items', expect.any(Object));
    expect(params.get('type')).toBe('article');
    expect(params.get('status')).toBe('published');
    expect(params.get('categoryId')).toBe('category-1');
    expect(params.get('tag')).toBe('test');
    expect(params.get('q')).toBe('item');
    expect(params.get('before')).toBe('prior');
    expect(result).toEqual({
      requestId: 'req-list',
      data: {
        items: [{ ...summary, indexStatus: { status: 'indexed', chunkCount: 2 } }],
        hasMore: true,
        nextCursor: 'next',
      },
    });
  });

  it('maps item details on reads and writes', async () => {
    api.get.mockReturnValue(of({ data: detail, requestId: 'req-get' }));
    expect(await firstValueFrom(service.getItem('item-1'))).toEqual({
      data: { ...detail, indexStatus: { status: 'indexed', chunkCount: 2 } },
      requestId: 'req-get',
    });
    expect(api.get).toHaveBeenLastCalledWith('tenant/knowledge/items/item-1');
    const payload = { title: 'Updated', categoryId: null };
    api.patch.mockReturnValue(of({ data: detail, requestId: 'req-update' }));
    expect(await firstValueFrom(service.updateItem('item-1', payload))).toEqual({
      data: { ...detail, indexStatus: { status: 'indexed', chunkCount: 2 } },
      requestId: 'req-update',
    });
    expect(api.patch).toHaveBeenCalledWith('tenant/knowledge/items/item-1', payload);
  });

  it('maps create, set status, and reindex responses', async () => {
    const createPayload = { title: 'New item', itemType: 'article' as const, categoryId: null };
    api.post.mockReturnValue(of({ data: detail, requestId: 'req-create' }));
    expect(await firstValueFrom(service.createItem(createPayload))).toEqual({
      data: { ...detail, indexStatus: { status: 'indexed', chunkCount: 2 } },
      requestId: 'req-create',
    });
    expect(api.post).toHaveBeenLastCalledWith('tenant/knowledge/items', createPayload);
    const setStatusWire: Schemas['SetStatusResponse'] = {
      id: 'item-1',
      status: 'archived',
      changed: true,
      updatedAt: '2026-07-02T00:00:00Z',
    };
    const statusPayload = { status: 'archived' as const };
    api.post.mockReturnValue(of({ data: setStatusWire }));
    expect(await firstValueFrom(service.setStatus('item-1', statusPayload))).toEqual({
      data: setStatusWire,
    });
    expect(api.post).toHaveBeenLastCalledWith(
      'tenant/knowledge/items/item-1/status',
      statusPayload,
    );
    const reindexWire: Schemas['ReindexResponse'] = { id: 'item-1', indexStatus };
    api.post.mockReturnValue(of({ data: reindexWire }));
    expect(await firstValueFrom(service.reindex('item-1'))).toEqual({
      data: { id: 'item-1', indexStatus: { status: 'indexed', chunkCount: 2 } },
    });
    expect(api.post).toHaveBeenLastCalledWith('tenant/knowledge/items/item-1/reindex', {});
  });

  it('maps category responses and deletes with a void response', async () => {
    api.get.mockReturnValue(of({ data: [category] }));
    expect(await firstValueFrom(service.listCategories())).toEqual({ data: [category] });
    expect(api.get).toHaveBeenLastCalledWith('tenant/knowledge/categories');
    api.post.mockReturnValue(of({ data: category }));
    expect(await firstValueFrom(service.createCategory({ name: 'General' }))).toEqual({
      data: category,
    });
    expect(api.post).toHaveBeenLastCalledWith('tenant/knowledge/categories', { name: 'General' });
    api.patch.mockReturnValue(of({ data: category }));
    expect(await firstValueFrom(service.renameCategory('category-1', { name: 'General' }))).toEqual(
      {
        data: category,
      },
    );
    expect(api.patch).toHaveBeenLastCalledWith('tenant/knowledge/categories/category-1', {
      name: 'General',
    });
    api.delete.mockReturnValue(of({ data: undefined }));
    expect(await firstValueFrom(service.deleteCategory('category-1'))).toEqual({ data: undefined });
    expect(api.delete).toHaveBeenCalledWith('tenant/knowledge/categories/category-1');
  });

  it('maps uploaded document responses and keeps the upload timeout disabled', async () => {
    const uploadWire: Schemas['KnowledgeItemDetailDto'] = {
      ...detail,
      itemType: 'document',
      source: 'uploaded',
      body: null,
      document: {
        originalFilename: 'test.pdf',
        contentType: 'application/pdf',
        sizeBytes: 4,
        createdAt: '2026-07-01T00:00:00Z',
      },
    };
    const formData = new FormData();
    formData.append('file', new Blob(['test']), 'test.pdf');
    api.post.mockReturnValue(of({ data: uploadWire, requestId: 'req-upload' }));
    expect(await firstValueFrom(service.uploadDocument(formData))).toEqual({
      data: { ...uploadWire, indexStatus: { status: 'indexed', chunkCount: 2 } },
      requestId: 'req-upload',
    });
    expect(api.post).toHaveBeenCalledWith(
      'tenant/knowledge/documents',
      formData,
      expect.anything(),
    );
    const context: unknown = api.post.mock.calls[0][2];
    if (!(context instanceof HttpContext)) throw new Error('Expected upload HttpContext');
    expect(context.get(HTTP_TIMEOUT_MS)).toBe(0);
  });
});
