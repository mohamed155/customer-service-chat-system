import { HttpParams, HttpResponse } from '@angular/common/http';
import { inject, Injectable } from '@angular/core';
import { map, Observable } from 'rxjs';
import type { components, operations } from '../../../core/api/generated/api';
import { ApiResponse } from '../../../core/api/api.models';
import { ApiService } from '../../../core/api/api.service';
import {
  CreateCategoryPayload,
  CreateItemPayload,
  ItemFilters,
  ItemListResponse,
  itemListResponseFromWire,
  KnowledgeCategory,
  knowledgeCategoryFromWire,
  KnowledgeItemDetail,
  knowledgeItemDetailFromWire,
  RenameCategoryPayload,
  ReindexResponse,
  reindexResponseFromWire,
  SetStatusPayload,
  SetStatusResponse,
  setStatusResponseFromWire,
  UpdateItemPayload,
} from '../../../core/api/knowledge.models';
import { noTimeout } from '../../../core/http/http-resilience';

type Schemas = components['schemas'];
type KnowledgeItemsQuery = NonNullable<operations['list_knowledge_items']['parameters']['query']>;

@Injectable({ providedIn: 'root' })
export class KnowledgeApiService {
  private readonly api = inject(ApiService);

  downloadFile(id: string): Observable<HttpResponse<Blob>> {
    return this.api.getFile(`tenant/knowledge/items/${id}/file`);
  }

  listItems(filters?: ItemFilters, cursor?: string): Observable<ApiResponse<ItemListResponse>> {
    const query: KnowledgeItemsQuery = {};
    if (filters?.type) {
      query.type = filters.type;
    }
    if (filters?.status) {
      query.status = filters.status;
    }
    if (filters?.categoryId) {
      query.categoryId = filters.categoryId;
    }
    if (filters?.tag) {
      query.tag = filters.tag;
    }
    if (filters?.q) {
      query.q = filters.q;
    }
    if (cursor) {
      query.before = cursor;
    }
    let params = new HttpParams();
    for (const [key, value] of Object.entries(query)) {
      if (value !== undefined) params = params.set(key, value);
    }
    return this.api
      .get<Schemas['ItemListResponse']>('tenant/knowledge/items', params)
      .pipe(
        map(({ data, ...response }) => ({ ...response, data: itemListResponseFromWire(data) })),
      );
  }

  getItem(id: string): Observable<ApiResponse<KnowledgeItemDetail>> {
    return this.api
      .get<Schemas['KnowledgeItemDetailDto']>(`tenant/knowledge/items/${id}`)
      .pipe(
        map(({ data, ...response }) => ({ ...response, data: knowledgeItemDetailFromWire(data) })),
      );
  }

  createItem(payload: CreateItemPayload): Observable<ApiResponse<KnowledgeItemDetail>> {
    return this.api
      .post<Schemas['KnowledgeItemDetailDto']>('tenant/knowledge/items', payload)
      .pipe(
        map(({ data, ...response }) => ({ ...response, data: knowledgeItemDetailFromWire(data) })),
      );
  }

  updateItem(id: string, payload: UpdateItemPayload): Observable<ApiResponse<KnowledgeItemDetail>> {
    return this.api
      .patch<Schemas['KnowledgeItemDetailDto']>(`tenant/knowledge/items/${id}`, payload)
      .pipe(
        map(({ data, ...response }) => ({ ...response, data: knowledgeItemDetailFromWire(data) })),
      );
  }

  setStatus(id: string, payload: SetStatusPayload): Observable<ApiResponse<SetStatusResponse>> {
    return this.api
      .post<Schemas['SetStatusResponse']>(`tenant/knowledge/items/${id}/status`, payload)
      .pipe(
        map(({ data, ...response }) => ({ ...response, data: setStatusResponseFromWire(data) })),
      );
  }

  listCategories(): Observable<ApiResponse<KnowledgeCategory[]>> {
    return this.api.get<Schemas['KnowledgeCategoryDto'][]>('tenant/knowledge/categories').pipe(
      map(({ data, ...response }) => ({
        ...response,
        data: data.map(knowledgeCategoryFromWire),
      })),
    );
  }

  createCategory(payload: CreateCategoryPayload): Observable<ApiResponse<KnowledgeCategory>> {
    return this.api
      .post<Schemas['KnowledgeCategoryDto']>('tenant/knowledge/categories', payload)
      .pipe(
        map(({ data, ...response }) => ({ ...response, data: knowledgeCategoryFromWire(data) })),
      );
  }

  renameCategory(
    id: string,
    payload: RenameCategoryPayload,
  ): Observable<ApiResponse<KnowledgeCategory>> {
    return this.api
      .patch<Schemas['KnowledgeCategoryDto']>(`tenant/knowledge/categories/${id}`, payload)
      .pipe(
        map(({ data, ...response }) => ({ ...response, data: knowledgeCategoryFromWire(data) })),
      );
  }

  deleteCategory(id: string): Observable<ApiResponse<void>> {
    return this.api.delete<void>(`tenant/knowledge/categories/${id}`);
  }

  uploadDocument(formData: FormData): Observable<ApiResponse<KnowledgeItemDetail>> {
    // The contract documents this multipart upload as text/plain, so there is no request schema.
    // An upload may take as long as the file needs, so it has no request timeout.
    return this.api
      .post<Schemas['KnowledgeItemDetailDto']>('tenant/knowledge/documents', formData, noTimeout())
      .pipe(
        map(({ data, ...response }) => ({ ...response, data: knowledgeItemDetailFromWire(data) })),
      );
  }

  reindex(id: string): Observable<ApiResponse<ReindexResponse>> {
    return this.api
      .post<Schemas['ReindexResponse']>(`tenant/knowledge/items/${id}/reindex`, {})
      .pipe(map(({ data, ...response }) => ({ ...response, data: reindexResponseFromWire(data) })));
  }
}
