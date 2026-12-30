import { TestBed } from '@angular/core/testing';
import { firstValueFrom, of, throwError } from 'rxjs';
import { ApiError } from '../../../core/api/api.models';
import type { components } from '../../../core/api/generated/api';
import { ApiService } from '../../../core/api/api.service';
import {
  CreateTenantPayload,
  PlatformTenantSummary,
  UpdateTenantPayload,
} from '../../../core/api/tenant-api.models';
import { PlatformTenantsService } from './platform-tenants.service';

describe('PlatformTenantsService', () => {
  let service: PlatformTenantsService;
  let api: {
    list: ReturnType<typeof vi.fn>;
    get: ReturnType<typeof vi.fn>;
    post: ReturnType<typeof vi.fn>;
    patch: ReturnType<typeof vi.fn>;
  };

  beforeEach(() => {
    api = {
      list: vi.fn(),
      get: vi.fn(),
      post: vi.fn(),
      patch: vi.fn(),
    };
    TestBed.configureTestingModule({
      providers: [PlatformTenantsService, { provide: ApiService, useValue: api }],
    });
    service = TestBed.inject(PlatformTenantsService);
  });

  it('lists tenants via GET /platform/tenants with the provided query', async () => {
    const response: components['schemas']['Page_TenantSummary'] = {
      items: [
        { id: 't-1', name: 'Acme', slug: 'acme', status: 'unknown-status', plan: 'custom-plan' },
      ],
      hasMore: true,
      nextCursor: 'next',
    };
    api.list.mockReturnValue(of({ data: response }));

    const result = await firstValueFrom(service.list({ status: 'active', limit: 10 }));

    expect(api.list).toHaveBeenCalledWith('/platform/tenants', { status: 'active', limit: 10 });
    expect(result.data).toEqual({
      items: [
        {
          id: 't-1',
          name: 'Acme',
          slug: 'acme',
          status: 'unknown-status',
          plan: 'custom-plan',
        } satisfies PlatformTenantSummary,
      ],
      nextCursor: 'next',
      hasMore: true,
    });
  });

  it('normalizes an omitted list cursor to null', async () => {
    api.list.mockReturnValue(of({ data: { items: [], hasMore: false } }));
    expect((await firstValueFrom(service.list())).data.nextCursor).toBeNull();
  });

  it('lists tenants with an empty query by default', async () => {
    api.list.mockReturnValue(of({ data: { items: [], nextCursor: null, hasMore: false } }));

    await firstValueFrom(service.list());

    expect(api.list).toHaveBeenCalledWith('/platform/tenants', {});
  });

  it('fetches a single tenant via GET /platform/tenants/:id', async () => {
    const response: components['schemas']['PlatformTenantDetail'] = {
      id: 't-1',
      name: 'Acme',
      slug: 'acme',
      status: 'active',
      plan: 'professional',
      contactName: 'Avery Operations',
      contactEmail: 'avery@acme.test',
      createdAt: '2026-01-01T00:00:00Z',
      updatedAt: '2026-01-01T00:00:00Z',
    };
    api.get.mockReturnValue(of({ data: response }));

    const result = await firstValueFrom(service.get('t-1'));

    expect(api.get).toHaveBeenCalledWith('/platform/tenants/t-1');
    expect(result.data).toEqual(response);
  });

  it('creates a tenant via POST /platform/tenants', async () => {
    const payload: CreateTenantPayload = {
      name: 'Acme Corp',
      slug: 'acme',
      plan: 'professional',
      contactName: 'Avery Operations',
      contactEmail: 'ops@acme.test',
    };
    const response: components['schemas']['PlatformTenantDetail'] = {
      id: 't-2',
      name: 'Acme Corp',
      slug: 'acme',
      status: 'active',
      plan: 'professional',
      contactName: 'Avery Operations',
      contactEmail: 'ops@acme.test',
      createdAt: '2026-01-01T00:00:00Z',
      updatedAt: '2026-01-01T00:00:00Z',
    };
    api.post.mockReturnValue(of({ data: response }));

    const result = await firstValueFrom(service.create(payload));

    expect(api.post).toHaveBeenCalledWith('/platform/tenants', payload);
    expect(result.data).toEqual(response);
  });

  it('updates a tenant via PATCH /platform/tenants/:id', async () => {
    const payload: UpdateTenantPayload = { name: 'Acme Inc', status: 'suspended' };
    const response: components['schemas']['PlatformTenantDetail'] = {
      id: 't-1',
      name: 'Acme Inc',
      slug: 'acme',
      status: 'suspended',
      plan: 'starter',
      createdAt: '2026-01-01T00:00:00Z',
      updatedAt: '2026-01-02T00:00:00Z',
    };
    api.patch.mockReturnValue(of({ data: response }));

    const result = await firstValueFrom(service.update('t-1', payload));

    expect(api.patch).toHaveBeenCalledWith('/platform/tenants/t-1', payload);
    expect(result.data).toEqual({ ...response, contactName: null, contactEmail: null });
  });

  it('propagates API errors from the underlying ApiService', async () => {
    const error: ApiError = { code: 'unauthenticated', message: 'No session', status: 401 };
    api.list.mockReturnValue(throwError(() => error));

    await expect(firstValueFrom(service.list())).rejects.toEqual(error);
  });
});
