import { provideZonelessChangeDetection } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideTaiga } from '@taiga-ui/core';
import { provideI18nTesting } from '../../../core/i18n/i18n.testing';
import { LegalHoldControlsComponent } from './legal-hold-controls.component';

describe('LegalHoldControlsComponent', () => {
  function mount(canManage: boolean, held = false) {
    TestBed.resetTestingModule();
    TestBed.configureTestingModule({
      imports: [LegalHoldControlsComponent],
      providers: [provideTaiga(), provideZonelessChangeDetection(), provideI18nTesting()],
    });
    const fixture = TestBed.createComponent(LegalHoldControlsComponent);
    fixture.componentRef.setInput('subjectType', 'customer');
    fixture.componentRef.setInput('canManage', canManage);
    fixture.componentRef.setInput('held', held);
    fixture.detectChanges();
    return fixture;
  }

  it('shows only the action that matches the current hold state', () => {
    const clearFixture = mount(true, true);
    const clearButtons = Array.from(
      (clearFixture.nativeElement as HTMLElement).querySelectorAll('button'),
    );
    expect(clearButtons.map((button) => button.textContent?.trim())).toEqual(['Clear legal hold']);

    const setFixture = mount(true, false);
    const setButtons = Array.from(
      (setFixture.nativeElement as HTMLElement).querySelectorAll('button'),
    );
    expect(setButtons.map((button) => button.textContent?.trim())).toEqual(['Set legal hold']);
  });

  it('emits the applicable request with the bounded reason', () => {
    const fixture = mount(true);
    const events: Array<{ held: boolean; reason: string }> = [];
    fixture.componentInstance.reasonChange.subscribe((value) =>
      fixture.componentRef.setInput('reason', value),
    );
    fixture.componentInstance.holdChange.subscribe((value) => events.push(value));
    const element = fixture.nativeElement as HTMLElement;
    const reason = element.querySelector<HTMLInputElement>('#legal-hold-reason');
    if (!reason) throw new Error('Hold reason should render');
    reason.value = 'Preserve for review';
    reason.dispatchEvent(new Event('input'));
    const buttons = Array.from(element.querySelectorAll('button'));
    buttons.find((button) => button.textContent?.includes('Set legal hold'))?.click();
    expect(events).toEqual([{ held: true, reason: 'Preserve for review' }]);
  });

  it('shows the permission denied message and hides actions without the combined permission', () => {
    const fixture = mount(false);
    const element = fixture.nativeElement as HTMLElement;
    expect(element.textContent).toContain('matching customer or conversation permission');
    expect(element.querySelectorAll('button')).toHaveLength(0);
  });
});
