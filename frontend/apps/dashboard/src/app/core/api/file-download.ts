import { HttpResponse } from '@angular/common/http';

/**
 * Saves a downloaded file. The name is `fileName` when the caller knows it, else the one in
 * `Content-Disposition`, else one with the extension of the content type.
 */
export function saveDownloadedFile(response: HttpResponse<Blob>, fileName?: string): void {
  if (!response.body) return;
  const url = URL.createObjectURL(response.body);
  const link = document.createElement('a');
  link.href = url;
  link.download =
    baseName(fileName) ||
    baseName(dispositionName(response)) ||
    `knowledge-document.${extension(response.headers.get('Content-Type'))}`;
  link.click();
  URL.revokeObjectURL(url);
}

const baseName = (name: string | undefined): string =>
  name
    ?.split(/[\\/]/)
    .pop()
    ?.replace(/\p{Cc}/gu, '') ?? '';

function dispositionName(response: HttpResponse<Blob>): string | undefined {
  const name = response.headers.get('Content-Disposition')?.match(/filename="(.*)"/i)?.[1];
  if (name === undefined) return undefined;
  // The server sends the name as UTF-8 bytes; the browser reads header bytes as Latin-1.
  const bytes = Uint8Array.from(name, (char) => char.charCodeAt(0));
  if ([...name].some((char) => char.charCodeAt(0) > 255)) return name;
  try {
    return new TextDecoder('utf-8', { fatal: true }).decode(bytes);
  } catch {
    return name;
  }
}

function extension(contentType: string | null): string {
  if (contentType?.includes('pdf')) return 'pdf';
  if (contentType?.includes('wordprocessingml')) return 'docx';
  if (contentType?.includes('markdown')) return 'md';
  return 'txt';
}
