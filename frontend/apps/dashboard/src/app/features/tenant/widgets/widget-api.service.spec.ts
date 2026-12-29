import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { firstValueFrom } from 'rxjs';
import { APP_CONFIG } from '../../../core/config/app-config';
import { WidgetApiService } from './widget-api.service';
import type { components } from '../../../core/api/generated/api';

type Schemas = components['schemas'];

const WIDGET: Schemas['WidgetInstanceDto'] = {
  id: 'wgt-1',
  publicId: 'pub-1',
  name: 'Support',
  displayName: 'Support Chat',
  primaryColor: '#0066FF',
  welcomeMessage: 'Hi!',
  position: 'bottom-right',
  theme: 'light',
  enabled: true,
  allowedDomains: ['example.com'],
  createdAt: '2026-07-01T00:00:00Z',
  updatedAt: '2026-07-10T00:00:00Z',
};

describe('WidgetApiService', () => {
  let service: WidgetApiService;
  let http: HttpTestingController;

  beforeEach(() => {
    TestBed.configureTestingModule({
      providers: [
        provideHttpClient(),
        provideHttpClientTesting(),
        WidgetApiService,
        {
          provide: APP_CONFIG,
          useValue: { apiBaseUrl: '/api/v1', appName: 'Test', environmentName: 'test' },
        },
      ],
    });
    service = TestBed.inject(WidgetApiService);
    http = TestBed.inject(HttpTestingController);
  });

  afterEach(() => http.verify());

  it('unwraps and maps the data envelope from list', async () => {
    const resultPromise = firstValueFrom(service.list());
    http.expectOne('/api/v1/tenant/widgets').flush({ data: [WIDGET] });
    const result = await resultPromise;
    expect(result.data).toEqual([
      {
        ...WIDGET,
        primaryColor: '#0066FF',
        welcomeMessage: 'Hi!',
        position: 'bottom-right',
        theme: 'light',
      },
    ]);
  });

  it('unwraps and maps the data envelope from get', async () => {
    const resultPromise = firstValueFrom(service.get('wgt-1'));
    http.expectOne('/api/v1/tenant/widgets/wgt-1').flush({ data: WIDGET });
    expect((await resultPromise).data.id).toBe('wgt-1');
  });

  it('posts a generated create payload and unwraps the returned widget', async () => {
    const payload: Schemas['CreateWidgetInstancePayload'] = { name: 'New Widget' };
    const resultPromise = firstValueFrom(service.create(payload));
    const request = http.expectOne('/api/v1/tenant/widgets');
    expect(request.request.method).toBe('POST');
    expect(request.request.body).toEqual(payload);
    request.flush({ data: WIDGET });
    expect((await resultPromise).data.id).toBe('wgt-1');
  });

  it('puts a generated update payload and unwraps the returned widget', async () => {
    const payload: Schemas['UpdateWidgetInstancePayload'] = {
      name: 'Support',
      displayName: 'Updated',
      enabled: true,
      allowedDomains: ['example.com'],
    };
    const resultPromise = firstValueFrom(service.update('wgt-1', payload));
    const request = http.expectOne('/api/v1/tenant/widgets/wgt-1');
    expect(request.request.method).toBe('PUT');
    expect(request.request.body).toEqual(payload);
    request.flush({ data: { ...WIDGET, displayName: 'Updated' } });
    expect((await resultPromise).data.displayName).toBe('Updated');
  });

  it('keeps delete as a void response', async () => {
    const resultPromise = firstValueFrom(service.delete('wgt-1'));
    const request = http.expectOne('/api/v1/tenant/widgets/wgt-1');
    expect(request.request.method).toBe('DELETE');
    request.flush(null);
    expect((await resultPromise).data).toBeNull();
  });

  it('unwraps the snippet data envelope', async () => {
    const resultPromise = firstValueFrom(service.getSnippet('wgt-1'));
    http
      .expectOne('/api/v1/tenant/widgets/wgt-1/snippet')
      .flush({ data: { snippet: '<script>widget</script>' } });
    expect((await resultPromise).data.snippet).toBe('<script>widget</script>');
  });
});
