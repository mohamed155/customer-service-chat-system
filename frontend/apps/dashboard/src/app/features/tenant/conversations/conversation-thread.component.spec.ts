import { provideZonelessChangeDetection } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideTransloco } from '@jsverse/transloco';
import { of } from 'rxjs';
import { LocaleService } from '../../../core/i18n/locale.service';
import { i18nConfig } from '../../../core/i18n/i18n.providers';
import { ConversationThreadComponent } from './conversation-thread.component';

class EmptyCatalogLoader {
  getTranslation() {
    return of({});
  }
}

describe('ConversationThreadComponent', () => {
  beforeEach(() => {
    TestBed.configureTestingModule({
      imports: [ConversationThreadComponent],
      providers: [
        provideZonelessChangeDetection(),
        provideTransloco({
          config: i18nConfig({ prodMode: true }),
          loader: EmptyCatalogLoader as never,
        }),
        { provide: LocaleService, useValue: { formatLocale: () => 'en' } },
      ],
    });
  });

  it('shows the thinking indicator without a blank bubble for an empty guard marker delta', () => {
    const fixture = TestBed.createComponent(ConversationThreadComponent);
    fixture.componentRef.setInput('messages', []);
    fixture.componentRef.setInput('activeGeneration', {
      generationId: 'generation-1',
      phase: 'streaming',
      buffer: '',
    });
    fixture.detectChanges();

    expect(fixture.nativeElement.querySelector('.ai-streaming')).toBeNull();
    expect(fixture.nativeElement.querySelector('app-ai-thinking-indicator')).not.toBeNull();
  });

  it('renders a streaming bubble after non-empty reply text arrives', () => {
    const fixture = TestBed.createComponent(ConversationThreadComponent);
    fixture.componentRef.setInput('messages', []);
    fixture.componentRef.setInput('activeGeneration', {
      generationId: 'generation-1',
      phase: 'streaming',
      buffer: 'Reply text',
    });
    fixture.detectChanges();

    expect(fixture.nativeElement.querySelector('.ai-streaming p')?.textContent.trim()).toBe(
      'Reply text',
    );
  });
});
