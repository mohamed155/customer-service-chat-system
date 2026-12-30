import { EnvironmentProviders, Provider, provideZonelessChangeDetection } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideTaiga } from '@taiga-ui/core';
import { of, Subject, throwError } from 'rxjs';
import { ApiError } from '../../../core/api/api.models';
import { APP_CONFIG } from '../../../core/config/app-config';
import { ApiService } from '../../../core/api/api.service';
import { PermissionsService } from '../../../core/authz/permissions.service';
import {
  provideTenantStore,
  tenantStore,
  testTenant,
} from '../../../core/state/testing/tenant-store.testing';
import { SkillsManagerComponent } from './skills-manager.component';

describe('SkillsManagerComponent', () => {
  let api: {
    get: ReturnType<typeof vi.fn>;
    post: ReturnType<typeof vi.fn>;
    patch: ReturnType<typeof vi.fn>;
    delete: ReturnType<typeof vi.fn>;
  };
  let permissions: { has: ReturnType<typeof vi.fn> };

  const wireSkills = [
    { id: 's-1', name: 'billing', agentCount: 3 },
    { id: 's-2', name: 'support', agentCount: 5 },
  ];

  function setup(hasManage: boolean, extraProviders: (Provider | EnvironmentProviders)[] = []) {
    api = { get: vi.fn(), post: vi.fn(), patch: vi.fn(), delete: vi.fn() };
    permissions = { has: vi.fn(() => hasManage) };
    api.get.mockReturnValue(of({ data: { data: wireSkills } }));
    TestBed.configureTestingModule({
      imports: [SkillsManagerComponent],
      providers: [
        provideTaiga(),
        provideZonelessChangeDetection(),
        { provide: APP_CONFIG, useValue: { apiBaseUrl: '/api/v1', production: false } },
        { provide: ApiService, useValue: api },
        { provide: PermissionsService, useValue: permissions },
        ...extraProviders,
      ],
    });
  }

  it('renders skills from the generated { data: Skill[] } API envelope', async () => {
    setup(true);
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(SkillsManagerComponent);
    fixture.detectChanges();

    await vi.waitFor(() => {
      expect(fixture.nativeElement.textContent).toContain('billing');
      expect(fixture.nativeElement.textContent).toContain('support');
    });
    expect(api.get).toHaveBeenCalledWith('tenant/skills');
  });

  it('shows skill loading errors with a request reference and retries the request', async () => {
    setup(true);
    const error: ApiError = {
      code: 'service_unavailable',
      message: 'private backend text',
      status: 503,
      requestId: 'req_skill_load',
    };
    api.get
      .mockReturnValueOnce(throwError(() => error))
      .mockReturnValueOnce(of({ data: { data: wireSkills } }));
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(SkillsManagerComponent);
    fixture.detectChanges();

    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.querySelector('app-inline-alert')).toBeTruthy();
    });
    expect(fixture.nativeElement.textContent).toContain(
      'The service is temporarily unavailable. Please try again.',
    );
    expect(fixture.nativeElement.textContent).not.toContain('private backend text');
    expect(fixture.nativeElement.querySelector('app-error-reference')).toBeTruthy();
    expect(fixture.nativeElement.querySelector('.skill-list')).toBeNull();

    (fixture.nativeElement.querySelector('app-button button') as HTMLButtonElement).click();
    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('billing');
    });
    expect(api.get).toHaveBeenCalledTimes(2);
  });

  it('shows add/rename/delete controls when user has members.manage', async () => {
    setup(true);
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(SkillsManagerComponent);
    fixture.detectChanges();

    await vi.waitFor(() => {
      expect(fixture.nativeElement.querySelector('.add-form')).toBeTruthy();
      expect(fixture.nativeElement.querySelector('.rename-btn')).toBeTruthy();
      expect(fixture.nativeElement.querySelector('.delete-btn')).toBeTruthy();
    });
  });

  it('shows read-only chips when user lacks members.manage', async () => {
    setup(false);
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(SkillsManagerComponent);
    fixture.detectChanges();

    await vi.waitFor(() => expect(fixture.nativeElement.textContent).toContain('billing'));
    expect(fixture.nativeElement.querySelector('.add-form')).toBeFalsy();
    expect(fixture.nativeElement.querySelector('.rename-btn')).toBeFalsy();
    expect(fixture.nativeElement.querySelector('.delete-btn')).toBeFalsy();
  });

  it('creates a new skill via POST', async () => {
    setup(true);
    api.post.mockReturnValue(of({ data: { id: 's-3', name: 'new-skill', agentCount: 0 } }));
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(SkillsManagerComponent);
    fixture.detectChanges();
    await vi.waitFor(() => expect(fixture.nativeElement.textContent).toContain('billing'));

    const input = fixture.nativeElement.querySelector('.add-form input') as HTMLInputElement;
    input.value = 'new-skill';
    input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter' }));

    await vi.waitFor(() =>
      expect(api.post).toHaveBeenCalledWith('tenant/skills', { name: 'new-skill' }),
    );
    expect(input.value).toBe('');
    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.textContent).toContain('new-skill');
    });
  });

  it('keeps the skill name on a failed create and shows a useful conflict error', async () => {
    setup(true);
    const error: ApiError = {
      code: 'conflict',
      message: 'private duplicate message',
      status: 409,
      requestId: 'req_skill_create',
    };
    api.post.mockReturnValue(throwError(() => error));
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(SkillsManagerComponent);
    fixture.detectChanges();
    await vi.waitFor(() => expect(fixture.nativeElement.textContent).toContain('billing'));

    const input = fixture.nativeElement.querySelector('.add-form input') as HTMLInputElement;
    input.value = 'billing';
    (fixture.nativeElement.querySelector('.add-btn') as HTMLButtonElement).click();

    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.nativeElement.querySelector('app-inline-alert')).toBeTruthy();
    });
    expect(input.value).toBe('billing');
    expect(fixture.nativeElement.textContent).toContain('A skill with this name already exists.');
    expect(fixture.nativeElement.textContent).not.toContain('private duplicate message');
    expect(fixture.nativeElement.querySelector('app-error-reference')).toBeTruthy();
  });

  it('keeps a newer name typed while the create request is pending', async () => {
    setup(true);
    const response = new Subject<{ data: { id: string; name: string; agentCount: number } }>();
    api.post.mockReturnValue(response);
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(SkillsManagerComponent);
    fixture.detectChanges();
    await vi.waitFor(() => expect(fixture.nativeElement.textContent).toContain('billing'));

    const input = fixture.nativeElement.querySelector('.add-form input') as HTMLInputElement;
    input.value = 'first skill';
    (fixture.nativeElement.querySelector('.add-btn') as HTMLButtonElement).click();
    await vi.waitFor(() =>
      expect(api.post).toHaveBeenCalledWith('tenant/skills', { name: 'first skill' }),
    );

    input.value = 'next skill';
    response.next({ data: { id: 's-3', name: 'first skill', agentCount: 0 } });
    response.complete();

    expect(input.value).toBe('next skill');
  });

  it('does not create while skills are loading or failed to load', async () => {
    setup(true);
    const pendingLoad = new Subject<{ data: { data: typeof wireSkills } }>();
    const error: ApiError = {
      code: 'service_unavailable',
      message: 'unavailable',
      status: 503,
    };
    api.get.mockReturnValueOnce(pendingLoad).mockReturnValueOnce(throwError(() => error));
    api.post.mockReturnValue(of({ data: { id: 's-3', name: 'new skill', agentCount: 0 } }));
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(SkillsManagerComponent);
    fixture.detectChanges();

    const input = fixture.nativeElement.querySelector('.add-form input') as HTMLInputElement;
    input.value = 'new skill';
    fixture.componentInstance.addSkill(input);
    expect(api.post).not.toHaveBeenCalled();

    pendingLoad.error(error);
    await vi.waitFor(() => expect(fixture.componentInstance.loadError()).toEqual(error));
    input.value = 'new skill';
    fixture.componentInstance.addSkill(input);
    expect(api.post).not.toHaveBeenCalled();
  });

  it('ignores Enter while an IME is composing a skill name', async () => {
    setup(true);
    api.post.mockReturnValue(of({ data: { id: 's-3', name: 'new skill', agentCount: 0 } }));
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(SkillsManagerComponent);
    fixture.detectChanges();
    await vi.waitFor(() => expect(fixture.nativeElement.textContent).toContain('billing'));

    const input = fixture.nativeElement.querySelector('.add-form input') as HTMLInputElement;
    input.value = 'new skill';
    const event = new KeyboardEvent('keydown', {
      key: 'Enter',
      isComposing: true,
      bubbles: true,
      cancelable: true,
    });
    input.dispatchEvent(event);

    expect(api.post).not.toHaveBeenCalled();
    expect(event.defaultPrevented).toBe(false);
    expect(input.value).toBe('new skill');
  });

  it('blocks duplicate create submits while pending and allows retry after failure', async () => {
    setup(true);
    const pendingCreate = new Subject<{ data: { id: string; name: string; agentCount: number } }>();
    api.post
      .mockReturnValueOnce(pendingCreate)
      .mockReturnValueOnce(of({ data: { id: 's-3', name: 'new skill', agentCount: 0 } }));
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(SkillsManagerComponent);
    fixture.detectChanges();
    await vi.waitFor(() => expect(fixture.nativeElement.textContent).toContain('billing'));

    const input = fixture.nativeElement.querySelector('.add-form input') as HTMLInputElement;
    const addButton = fixture.nativeElement.querySelector('.add-btn') as HTMLButtonElement;
    input.value = 'new skill';
    fixture.componentInstance.addSkill(input);
    fixture.detectChanges();
    expect(addButton.disabled).toBe(true);
    fixture.componentInstance.addSkill(input);
    expect(api.post).toHaveBeenCalledTimes(1);

    pendingCreate.error({ code: 'conflict', message: 'duplicate', status: 409 });
    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(fixture.componentInstance.actionError()?.code).toBe('conflict');
    });
    expect(addButton.disabled).toBe(false);
    expect(input.value).toBe('new skill');

    fixture.componentInstance.addSkill(input);
    expect(api.post).toHaveBeenCalledTimes(2);
  });

  it('renames a skill via PATCH', async () => {
    setup(true);
    api.patch.mockReturnValue(of({ data: { id: 's-1', name: 'billing-v2', agentCount: 3 } }));
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(SkillsManagerComponent);
    fixture.detectChanges();
    await vi.waitFor(() => expect(fixture.nativeElement.textContent).toContain('billing'));

    const renameButton = fixture.nativeElement.querySelector('.rename-btn') as HTMLButtonElement;
    expect(renameButton.getAttribute('aria-label')).toBe('Rename skill billing');
    renameButton.click();
    fixture.detectChanges();
    const editInput = fixture.nativeElement.querySelector('.skill-item input') as HTMLInputElement;
    const currentRenameButton = fixture.nativeElement.querySelector(
      '.rename-btn',
    ) as HTMLButtonElement;
    editInput.focus();
    editInput.value = 'billing-v2';
    editInput.dispatchEvent(new Event('blur'));

    await vi.waitFor(() =>
      expect(api.patch).toHaveBeenCalledWith('tenant/skills/s-1', { name: 'billing-v2' }),
    );
    expect(document.activeElement).not.toBe(currentRenameButton);
  });

  it('returns focus to the rename control after Enter saves', async () => {
    setup(true);
    api.patch.mockReturnValue(of({ data: { id: 's-1', name: 'billing-v2', agentCount: 3 } }));
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(SkillsManagerComponent);
    fixture.detectChanges();
    await vi.waitFor(() => expect(fixture.nativeElement.textContent).toContain('billing'));

    const renameButton = fixture.nativeElement.querySelector('.rename-btn') as HTMLButtonElement;
    renameButton.click();
    fixture.detectChanges();
    const input = fixture.nativeElement.querySelector('.skill-item input') as HTMLInputElement;
    input.focus();
    input.value = 'billing-v2';
    input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    fixture.detectChanges();

    expect(api.patch).toHaveBeenCalledWith('tenant/skills/s-1', { name: 'billing-v2' });
    expect(document.activeElement).toBe(renameButton);
  });

  it('labels the rename input with the skill name', async () => {
    setup(true);
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(SkillsManagerComponent);
    fixture.detectChanges();
    await vi.waitFor(() => expect(fixture.nativeElement.textContent).toContain('billing'));

    (fixture.nativeElement.querySelector('.rename-btn') as HTMLButtonElement).click();
    await fixture.whenStable();
    fixture.detectChanges();

    const input = fixture.nativeElement.querySelector('.skill-item input') as HTMLInputElement;
    expect(input.getAttribute('aria-label')).toBe('Rename skill billing');
  });

  it('ignores Enter while an IME is composing a renamed skill', async () => {
    setup(true);
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(SkillsManagerComponent);
    fixture.detectChanges();
    await vi.waitFor(() => expect(fixture.nativeElement.textContent).toContain('billing'));

    (fixture.nativeElement.querySelector('.rename-btn') as HTMLButtonElement).click();
    await fixture.whenStable();
    fixture.detectChanges();
    const input = fixture.nativeElement.querySelector('.skill-item input') as HTMLInputElement;
    const event = new KeyboardEvent('keydown', {
      key: 'Enter',
      isComposing: true,
      bubbles: true,
      cancelable: true,
    });
    input.dispatchEvent(event);

    expect(api.patch).not.toHaveBeenCalled();
    expect(fixture.componentInstance.editingId()).toBe('s-1');
    expect(document.activeElement).toBe(input);
    expect(event.defaultPrevented).toBe(false);
  });

  it('focuses the rename input when editing starts', async () => {
    setup(true);
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(SkillsManagerComponent);
    fixture.detectChanges();
    await vi.waitFor(() => expect(fixture.nativeElement.textContent).toContain('billing'));

    (fixture.nativeElement.querySelector('.rename-btn') as HTMLButtonElement).click();
    await fixture.whenStable();
    fixture.detectChanges();

    const input = fixture.nativeElement.querySelector('.skill-item input') as HTMLInputElement;
    expect(document.activeElement).toBe(input);
  });

  it('cancels a pending rename before tenant-switch blur can save it', async () => {
    setup(true, [provideTenantStore()]);
    tenantStore().activate(testTenant('tenant-1', 'Acme'));
    api.patch.mockReturnValue(of({ data: { id: 's-1', name: 'billing-v2', agentCount: 3 } }));
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(SkillsManagerComponent);
    fixture.detectChanges();
    await vi.waitFor(() => expect(fixture.nativeElement.textContent).toContain('billing'));

    (fixture.nativeElement.querySelector('.rename-btn') as HTMLButtonElement).click();
    fixture.detectChanges();
    const input = fixture.nativeElement.querySelector('.skill-item input') as HTMLInputElement;
    input.value = 'billing-v2';
    tenantStore().switchTo(testTenant('tenant-2', 'Two'));
    input.dispatchEvent(new Event('blur'));
    fixture.detectChanges();

    expect(fixture.componentInstance.editingId()).toBeNull();
    expect(api.patch).not.toHaveBeenCalled();
  });

  it('cancels rename on Escape and ignores the following blur', async () => {
    setup(true);
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(SkillsManagerComponent);
    fixture.detectChanges();
    await vi.waitFor(() => expect(fixture.nativeElement.textContent).toContain('billing'));

    const renameButton = fixture.nativeElement.querySelector('.rename-btn') as HTMLButtonElement;
    renameButton.click();
    fixture.detectChanges();
    const input = fixture.nativeElement.querySelector('.skill-item input') as HTMLInputElement;
    input.focus();
    let escapeBubbled = false;
    fixture.nativeElement.addEventListener('keydown', (event: KeyboardEvent) => {
      if (event.key === 'Escape') escapeBubbled = true;
    });
    input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    input.dispatchEvent(new Event('blur'));
    fixture.detectChanges();

    expect(escapeBubbled).toBe(false);
    expect(fixture.componentInstance.editingId()).toBeNull();
    expect(api.patch).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(renameButton);
  });

  it('deletes a skill via DELETE', async () => {
    setup(true);
    api.delete.mockReturnValue(of({ data: undefined }));
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(SkillsManagerComponent);
    fixture.detectChanges();
    await vi.waitFor(() => expect(fixture.nativeElement.textContent).toContain('billing'));
    (fixture.nativeElement.querySelector('.delete-btn') as HTMLButtonElement).click();
    await vi.waitFor(() => expect(api.delete).toHaveBeenCalledWith('tenant/skills/s-1'));
  });

  it('counts agents with the plural of the language', async () => {
    setup(true);
    api.get.mockReturnValue(
      of({
        data: {
          data: [
            { id: 's-1', name: 'billing', agentCount: 1 },
            { id: 's-2', name: 'support', agentCount: 5 },
          ],
        },
      }),
    );
    await TestBed.compileComponents();
    const fixture = TestBed.createComponent(SkillsManagerComponent);
    fixture.detectChanges();

    await vi.waitFor(() => {
      const counts = [...fixture.nativeElement.querySelectorAll('.skill-count')].map(
        (el: Element) => el.textContent?.trim(),
      );
      expect(counts).toEqual(['1 agent', '5 agents']);
    });
  });
});
