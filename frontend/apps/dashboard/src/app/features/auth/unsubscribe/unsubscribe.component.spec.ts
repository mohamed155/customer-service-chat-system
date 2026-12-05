import { provideZonelessChangeDetection } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { ActivatedRoute, convertToParamMap, provideRouter, Router } from '@angular/router';
import { BehaviorSubject, of, Subject, throwError } from 'rxjs';
import { NotificationPreferencesApiService } from '../../../core/api/notification-preferences-api.service';
import { UnsubscribeComponent } from './unsubscribe.component';

describe('UnsubscribeComponent', () => {
  let api: { unsubscribe: ReturnType<typeof vi.fn> };
  let queryParamMap: BehaviorSubject<ReturnType<typeof convertToParamMap>>;
  let navigate: ReturnType<typeof vi.fn>;

  function mount(
    initial: Record<string, string> = { token: 'private-token' },
    unsubscribe = vi.fn(() => of({ data: undefined })),
  ) {
    queryParamMap = new BehaviorSubject(convertToParamMap(initial));
    api = { unsubscribe };
    navigate = vi.fn(() => Promise.resolve(true));
    TestBed.configureTestingModule({
      imports: [UnsubscribeComponent],
      providers: [
        provideZonelessChangeDetection(),
        provideRouter([]),
        { provide: ActivatedRoute, useValue: { queryParamMap } },
        { provide: Router, useValue: { navigate } },
        { provide: NotificationPreferencesApiService, useValue: api },
      ],
    });
    const fixture = TestBed.createComponent(UnsubscribeComponent);
    fixture.detectChanges();
    return fixture;
  }

  it('shows the missing-token state and does not make a request', async () => {
    const fixture = mount({});
    await fixture.whenStable();
    fixture.detectChanges();
    const element = fixture.nativeElement as HTMLElement;
    expect(element.textContent).toContain('This unsubscribe link is incomplete');
    expect(api.unsubscribe).not.toHaveBeenCalled();
  });

  it('removes the token and waits for confirmation before posting once', async () => {
    const response = new Subject<{ data: undefined }>();
    const fixture = mount(
      { token: 'private-token' },
      vi.fn(() => response),
    );
    await vi.waitFor(() =>
      expect((fixture.nativeElement as HTMLElement).textContent).toContain('Stop these emails?'),
    );
    expect(navigate).toHaveBeenCalledWith([], {
      relativeTo: expect.anything(),
      queryParams: {},
      queryParamsHandling: '',
      replaceUrl: true,
    });
    await Promise.resolve();
    expect(api.unsubscribe).not.toHaveBeenCalled();
    const element = fixture.nativeElement as HTMLElement;
    expect(element.textContent).not.toContain('private-token');
    expect(document.activeElement?.id).toBe('unsubscribe-result-heading');
    const unsubscribe = Array.from(element.querySelectorAll('button')).find((button) =>
      button.textContent?.includes('Unsubscribe'),
    );
    unsubscribe?.click();
    unsubscribe?.click();
    await vi.waitFor(() => expect(api.unsubscribe).toHaveBeenCalledOnce());
    expect(api.unsubscribe).toHaveBeenCalledWith('private-token');
    fixture.detectChanges();
    fixture.detectChanges();
    expect(api.unsubscribe).toHaveBeenCalledOnce();
    const pendingButton = (fixture.nativeElement as HTMLElement).querySelector('button');
    expect(pendingButton?.disabled).toBe(true);
    expect(pendingButton?.getAttribute('aria-busy')).toBe('true');
    response.next({ data: undefined });
    response.complete();
    await vi.waitFor(() =>
      expect((fixture.nativeElement as HTMLElement).textContent).toContain(
        'You will no longer get these emails.',
      ),
    );
    fixture.detectChanges();
    expect((fixture.nativeElement as HTMLElement).textContent).toContain(
      'You will no longer get these emails.',
    );
    expect((fixture.nativeElement as HTMLElement).querySelector('a')?.getAttribute('href')).toBe(
      '/tenant/settings/notifications',
    );
  });

  it('shows rate limiting and retries the same token', async () => {
    const unsubscribe = vi
      .fn()
      .mockReturnValueOnce(throwError(() => ({ status: 429, code: 'rate_limited' })))
      .mockReturnValueOnce(of({ data: undefined }));
    const fixture = mount({ token: 'private-token' }, unsubscribe);
    await vi.waitFor(() =>
      expect((fixture.nativeElement as HTMLElement).textContent).toContain('Stop these emails?'),
    );
    Array.from((fixture.nativeElement as HTMLElement).querySelectorAll('button'))
      .find((button) => button.textContent?.includes('Unsubscribe'))
      ?.click();
    await vi.waitFor(() =>
      expect((fixture.nativeElement as HTMLElement).textContent).toContain(
        'Please try again shortly.',
      ),
    );
    fixture.detectChanges();
    const element = fixture.nativeElement as HTMLElement;
    expect(element.textContent).toContain('Please try again shortly.');
    Array.from(element.querySelectorAll('button'))
      .find((button) => button.textContent?.includes('Try again'))
      ?.click();
    await vi.waitFor(() =>
      expect((fixture.nativeElement as HTMLElement).textContent).toContain(
        'You will no longer get these emails.',
      ),
    );
    fixture.detectChanges();
    expect(api.unsubscribe).toHaveBeenCalledTimes(2);
    expect(api.unsubscribe).toHaveBeenNthCalledWith(2, 'private-token');
    expect(element.textContent).toContain('You will no longer get these emails.');
  });

  it('shows a request reference and retry for a server error', async () => {
    const unsubscribe = vi
      .fn()
      .mockReturnValueOnce(
        throwError(() => ({ status: 503, code: 'service_unavailable', requestId: 'req_12345678' })),
      )
      .mockReturnValueOnce(of({ data: undefined }));
    const fixture = mount({ token: 'private-token' }, unsubscribe);
    await vi.waitFor(() =>
      expect((fixture.nativeElement as HTMLElement).textContent).toContain('Stop these emails?'),
    );
    Array.from((fixture.nativeElement as HTMLElement).querySelectorAll('button'))
      .find((button) => button.textContent?.includes('Unsubscribe'))
      ?.click();
    await vi.waitFor(() =>
      expect((fixture.nativeElement as HTMLElement).textContent).toContain(
        'We could not update your email preferences.',
      ),
    );
    fixture.detectChanges();
    const element = fixture.nativeElement as HTMLElement;
    expect(element.textContent).toContain('We could not update your email preferences.');
    expect(element.textContent).toContain('12345678');
    Array.from(element.querySelectorAll('button'))
      .find((button) => button.textContent?.includes('Try again'))
      ?.click();
    await vi.waitFor(() =>
      expect((fixture.nativeElement as HTMLElement).textContent).toContain(
        'You will no longer get these emails.',
      ),
    );
    fixture.detectChanges();
    expect(api.unsubscribe).toHaveBeenCalledTimes(2);
    expect(element.textContent).toContain('You will no longer get these emails.');
  });
});
