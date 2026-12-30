import {
  ApplicationConfig,
  ErrorHandler,
  provideAppInitializer,
  inject,
  provideBrowserGlobalErrorListeners,
} from '@angular/core';
import { provideHttpClient, withFetch, withInterceptors } from '@angular/common/http';
import {
  provideRouter,
  withComponentInputBinding,
  withNavigationErrorHandler,
  withPreloading,
} from '@angular/router';
import { provideTaiga } from '@taiga-ui/core';
import { provideEffects } from '@ngrx/effects';
import { provideStore } from '@ngrx/store';
import { environment } from '../environments/environment';
import { APP_CONFIG } from './core/config/app-config';
import { routes } from './app.routes';
import { AppUiEffects } from './core/state/app-ui.effects';
import { appUiFeature } from './core/state/app-ui.feature';
import { authTokenInterceptor } from './core/http/auth-token.interceptor';
import { problemAcceptInterceptor } from './core/http/problem-accept.interceptor';
import { apiErrorInterceptor } from './core/http/api-error.interceptor';
import { requestIdInterceptor } from './core/http/request-id.interceptor';
import { httpResilienceInterceptor } from './core/http/http-resilience.interceptor';
import { blobErrorInterceptor } from './core/http/blob-error.interceptor';
import { ClientErrorReporter } from './core/errors/client-error-reporter';
import { provideI18n } from './core/i18n/i18n.providers';
import { GlobalErrorHandler } from './core/errors/global-error-handler';
import { TenantContextEffects } from './core/state/tenant-context.effects';
import { devtoolsProviders } from './core/state/devtools';
import { tenantContextFeature } from './core/state/tenant-context.feature';
import { tenantContextInterceptor } from './core/http/tenant-context.interceptor';
import { devIdentityInterceptor } from './core/http/dev-identity.interceptor';
import { sessionRefreshInterceptor } from './core/http/session-refresh.interceptor';
import { stepUpInterceptor } from './core/http/step-up.interceptor';
import { CurrentUserService } from './core/tenant/current-user.service';
import { AppUpdateService } from './core/version/app-update.service';
import { recoverFromChunkLoadError } from './core/version/chunk-recovery';
import { IdlePreloadStrategy } from './core/router/idle-preload.strategy';

export const appConfig: ApplicationConfig = {
  providers: [
    provideBrowserGlobalErrorListeners(),
    provideRouter(
      routes,
      withComponentInputBinding(),
      // A lazy route whose files a deploy removed: load the page again (MOH-167).
      withNavigationErrorHandler(recoverFromChunkLoadError),
      // Routes marked `data: { preload: true }` load when the browser is idle (MOH-171).
      withPreloading(IdlePreloadStrategy),
    ),
    provideHttpClient(
      withFetch(),
      withInterceptors([
        // First, so the ID is on the request every later interceptor and the error handler see.
        requestIdInterceptor,
        authTokenInterceptor,
        // Ask for errors as problem+json; the mapper reads that and the legacy envelope (MOH-199).
        problemAcceptInterceptor,
        tenantContextInterceptor,
        devIdentityInterceptor,
        // Outside apiErrorInterceptor on purpose: it sees the mapped error, and it retries once.
        stepUpInterceptor,
        apiErrorInterceptor,
        // A 401 from an expired access token: refresh once and send the call again (MOH-93). Inside
        // apiErrorInterceptor, so the session-expired handling only sees a refresh that failed.
        sessionRefreshInterceptor,
        // Closest to the network, inside apiErrorInterceptor: it sees raw HTTP errors for the retry
        // rules, and a timeout it raises is mapped to an ApiError on the way out.
        httpResilienceInterceptor,
        // Decode binary request errors before auth refresh and API error mapping see them.
        blobErrorInterceptor,
      ]),
    ),
    // Taiga's text-scale watcher writes HTML into a hidden iframe, which Trusted Types blocks and a
    // policy cannot cover (the iframe is its own context). See frontend/CLAUDE.md, Trusted Types.
    provideTaiga({ fontScaling: false }),
    provideStore({
      [appUiFeature.name]: appUiFeature.reducer,
      [tenantContextFeature.name]: tenantContextFeature.reducer,
    }),
    provideEffects(AppUiEffects, TenantContextEffects),
    // Watches for a newer release while the page stays open (MOH-167). Does not block start-up.
    provideAppInitializer(() => inject(AppUpdateService).start()),
    // Listens for page hide and unhandled rejections, to report browser errors (MOH-168).
    provideAppInitializer(() => inject(ClientErrorReporter).start()),
    provideAppInitializer(() => {
      const cus = inject(CurrentUserService);
      return cus.load();
    }),
    // Text, dates and numbers in the active language, and Taiga's own text with it (MOH-155).
    ...provideI18n(),
    ...devtoolsProviders,
    { provide: APP_CONFIG, useValue: environment },
    { provide: ErrorHandler, useClass: GlobalErrorHandler },
  ],
};
