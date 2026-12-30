import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { firstValueFrom } from 'rxjs';
import { APP_CONFIG } from '../config/app-config';
import { AnalyticsApiService } from './analytics-api.service';

describe('AnalyticsApiService', () => {
  beforeEach(() =>
    TestBed.configureTestingModule({
      providers: [
        provideHttpClient(),
        provideHttpClientTesting(),
        {
          provide: APP_CONFIG,
          useValue: { apiBaseUrl: '/api/v1', appName: 'Test', environmentName: 'test' },
        },
      ],
    }),
  );

  it('maps flat summary and timeseries DTOs from the backend', async () => {
    const service = TestBed.inject(AnalyticsApiService);
    const http = TestBed.inject(HttpTestingController);
    const summaryPromise = firstValueFrom(service.getSummary());
    const timeseriesPromise = firstValueFrom(service.getTimeseries());

    http.expectOne('/api/v1/tenant/analytics/summary').flush({
      range: { from: '2026-01-01', to: '2026-01-02' },
      conversation_volume: 8,
      concluded_count: 6,
      satisfaction_count: 1,
      total_tokens: 99,
      unattributed_tokens: 3,
      channels: [{ channel: 'widget', conversation_count: 8, share: 1 }],
    });
    http.expectOne('/api/v1/tenant/analytics/timeseries').flush({
      range: { from: '2026-01-01', to: '2026-01-02' },
      days: [
        {
          date: '2026-01-01',
          conversation_volume: 8,
          ai_resolved: 5,
          handed_off: 1,
          satisfaction_count: 1,
          total_tokens: 99,
        },
      ],
    });

    expect((await summaryPromise).data).toMatchObject({
      conversationVolume: 8,
      channel: null,
      aiResolutionRate: null,
      channels: [{ conversationCount: 8 }],
    });
    expect((await timeseriesPromise).data).toMatchObject({
      channel: null,
      days: [{ conversationVolume: 8, satisfactionAvg: null }],
    });
    http.verify();
  });
});
