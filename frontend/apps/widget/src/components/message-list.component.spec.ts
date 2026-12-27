import { TestBed } from '@angular/core/testing';
import { MessageListComponent } from './message-list.component';

describe('MessageListComponent', () => {
  it('does not render a streaming indicator for the empty guard delta', () => {
    const fixture = TestBed.createComponent(MessageListComponent);
    fixture.componentRef.setInput('messages', []);
    fixture.componentRef.setInput('streamingText', '');
    fixture.detectChanges();

    expect(fixture.nativeElement.querySelector('hx-typing-indicator')).toBeNull();
  });

  it('renders a streaming indicator after visible reply text arrives', () => {
    const fixture = TestBed.createComponent(MessageListComponent);
    fixture.componentRef.setInput('messages', []);
    fixture.componentRef.setInput('streamingText', 'Reply text');
    fixture.detectChanges();

    expect(fixture.nativeElement.querySelector('hx-typing-indicator')).toBeTruthy();
  });
});
