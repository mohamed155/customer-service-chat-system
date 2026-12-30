import { HttpParams } from '@angular/common/http';
import { inject, Injectable } from '@angular/core';
import { map, Observable } from 'rxjs';
import { ApiListQuery, ApiResponse, PaginatedResponse } from './api.models';
import type { components } from './generated/api';
import { ApiService } from './api.service';

type Schemas = components['schemas'];
import {
  ConversationSummary,
  conversationSummaryFromWire,
  CreateCustomerPayload,
  createPayloadToWire,
  Customer,
  CustomerDetail,
  customerDetailFromWire,
  customerFromWire,
  UpdateCustomerRequest,
  updatePayloadToWire,
} from './tenant-api.models';

@Injectable({ providedIn: 'root' })
export class CustomersApiService {
  private readonly api = inject(ApiService);

  list(
    query: Pick<ApiListQuery, 'q' | 'limit'> = {},
    cursor?: string,
  ): Observable<ApiResponse<PaginatedResponse<Customer>>> {
    return this.api
      .get<Schemas['CustomerListResponse']>(
        '/tenant/customers',
        this.buildParams({ ...query, cursor }),
      )
      .pipe(
        map(({ data, ...response }) => ({
          ...response,
          data: {
            items: data.data.map(customerFromWire),
            nextCursor: data.pagination.next_cursor ?? null,
            hasMore: data.pagination.has_more,
          },
        })),
      );
  }

  getCustomer(id: string): Observable<ApiResponse<CustomerDetail>> {
    return this.api.get<Schemas['CustomerDetailResponse']>(`/tenant/customers/${id}`).pipe(
      map(({ data, ...response }) => ({
        ...response,
        data: customerDetailFromWire(data.data),
      })),
    );
  }

  createCustomer(payload: CreateCustomerPayload): Observable<ApiResponse<CustomerDetail>> {
    const wirePayload = createPayloadToWire(payload);
    return this.api.post<Schemas['CustomerDetailResponse']>('/tenant/customers', wirePayload).pipe(
      map(({ data, ...response }) => ({
        ...response,
        data: customerDetailFromWire(data.data),
      })),
    );
  }

  updateCustomer(
    id: string,
    payload: UpdateCustomerRequest,
  ): Observable<ApiResponse<CustomerDetail>> {
    const wirePayload = updatePayloadToWire(payload);
    return this.api
      .patch<Schemas['CustomerDetailResponse']>(`/tenant/customers/${id}`, wirePayload)
      .pipe(
        map(({ data, ...response }) => ({
          ...response,
          data: customerDetailFromWire(data.data),
        })),
      );
  }

  getConversationHistory(
    id: string,
  ): Observable<ApiResponse<PaginatedResponse<ConversationSummary>>> {
    return this.api.get<Schemas['HistoryResponse']>(`/tenant/customers/${id}/conversations`).pipe(
      map(({ data, ...response }) => ({
        ...response,
        data: {
          items: data.data.map(conversationSummaryFromWire),
          nextCursor: data.pagination.next_cursor ?? null,
          hasMore: data.pagination.has_more,
        },
      })),
    );
  }

  private buildParams(query: ApiListQuery): HttpParams {
    let params = new HttpParams();
    for (const [key, value] of Object.entries(query))
      if (value !== undefined) params = params.set(key, String(value));
    return params;
  }
}
