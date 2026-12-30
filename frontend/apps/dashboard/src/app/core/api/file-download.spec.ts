import { HttpHeaders, HttpResponse } from '@angular/common/http';
import { saveDownloadedFile } from './file-download';

describe('saveDownloadedFile', () => {
  let saved: string;

  beforeEach(() => {
    saved = '';
    vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:file');
    vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => undefined);
    vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (
      this: HTMLAnchorElement,
    ) {
      saved = this.download;
    });
  });

  afterEach(() => vi.restoreAllMocks());

  const response = (headers: Record<string, string>) =>
    new HttpResponse({ body: new Blob(['x']), headers: new HttpHeaders(headers) });

  it('prefers the name the caller knows, without any path', () => {
    saveDownloadedFile(response({}), '../policies/Refunds.docx');
    expect(saved).toBe('Refunds.docx');
    expect(URL.revokeObjectURL).toHaveBeenCalledWith('blob:file');
  });

  it('reads a UTF-8 name from Content-Disposition', () => {
    const latin1 = String.fromCharCode(...new TextEncoder().encode('سياسة.pdf'));
    saveDownloadedFile(response({ 'Content-Disposition': `attachment; filename="${latin1}"` }));
    expect(saved).toBe('سياسة.pdf');
  });

  it('keeps a Latin-1 name that is not UTF-8', () => {
    saveDownloadedFile(response({ 'Content-Disposition': 'attachment; filename="café.txt"' }));
    expect(saved).toBe('café.txt');
  });

  it('keeps a name that contains quotes', () => {
    saveDownloadedFile(
      response({ 'Content-Disposition': 'attachment; filename="The "gold" plan.pdf"' }),
    );
    expect(saved).toBe('The "gold" plan.pdf');
  });

  it.each([
    ['application/pdf', 'pdf'],
    ['application/vnd.openxmlformats-officedocument.wordprocessingml.document', 'docx'],
    ['text/markdown', 'md'],
    ['text/plain', 'txt'],
  ])('falls back to the extension of %s', (type, ext) => {
    saveDownloadedFile(response({ 'Content-Type': type }));
    expect(saved).toBe(`knowledge-document.${ext}`);
  });

  it('does nothing without a body', () => {
    saveDownloadedFile(new HttpResponse<Blob>({ body: null }));
    expect(URL.createObjectURL).not.toHaveBeenCalled();
  });
});
