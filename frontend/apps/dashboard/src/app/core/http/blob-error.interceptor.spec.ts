import { HttpClient, provideHttpClient, withInterceptors } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { firstValueFrom } from 'rxjs';
import { blobErrorInterceptor } from './blob-error.interceptor';

describe('blobErrorInterceptor', () => {
  let http: HttpTestingController;

  beforeEach(() => {
    TestBed.configureTestingModule({
      providers: [
        provideHttpClient(withInterceptors([blobErrorInterceptor])),
        provideHttpClientTesting(),
      ],
    });
    http = TestBed.inject(HttpTestingController);
  });

  afterEach(() => http.verify());

  it('decodes JSON error blobs into HttpErrorResponse bodies', async () => {
    const client = TestBed.inject(HttpClient);
    const result = firstValueFrom(client.get('/file', { responseType: 'blob' }));
    http.expectOne('/file').flush(
      new Blob([JSON.stringify({ code: 'not_found', status: 404 })], {
        type: 'application/problem+json',
      }),
      { status: 404, statusText: 'Not Found' },
    );
    await expect(result).rejects.toMatchObject({
      status: 404,
      error: { code: 'not_found', status: 404 },
    });
  });

  it('preserves a non-JSON blob error', async () => {
    const client = TestBed.inject(HttpClient);
    const result = firstValueFrom(client.get('/file', { responseType: 'blob' }));
    http.expectOne('/file').flush(new Blob(['broken']), { status: 500, statusText: 'Error' });
    await expect(result).rejects.toMatchObject({ status: 500, error: expect.any(Blob) });
  });
});
