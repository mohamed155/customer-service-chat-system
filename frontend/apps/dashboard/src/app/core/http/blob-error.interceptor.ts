import { HttpErrorResponse, HttpInterceptorFn } from '@angular/common/http';
import { catchError, from, mergeMap, throwError } from 'rxjs';

/** Restores JSON problem bodies returned as Blob errors before the normal error interceptors. */
export const blobErrorInterceptor: HttpInterceptorFn = (request, next) =>
  next(request).pipe(
    catchError((error: unknown) => {
      if (!(error instanceof HttpErrorResponse) || !(error.error instanceof Blob))
        return throwError(() => error);
      return from(error.error.text()).pipe(
        mergeMap((text) => throwError(() => withJsonBody(error, text))),
      );
    }),
  );

/** The same error with its body parsed, or unchanged when the body is not JSON. */
function withJsonBody(error: HttpErrorResponse, text: string): HttpErrorResponse {
  try {
    return new HttpErrorResponse({
      error: JSON.parse(text) as unknown,
      status: error.status,
      statusText: error.statusText,
      headers: error.headers,
      ...(error.url ? { url: error.url } : {}),
    });
  } catch {
    return error;
  }
}
