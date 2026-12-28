import { expect, test } from './support/test';

const identity = {
  id: 'u1',
  email: 'owner@example.test',
  displayName: 'Owner',
  platformRole: null,
  platformPermissions: [],
  staffTenantPermissions: null,
  memberships: [
    {
      tenantId: 't1',
      tenantName: 'W',
      tenantSlug: 'w',
      role: 'owner',
      permissions: ['ai_agent.view', 'ai_agent.manage'],
    },
  ],
};

test('AI agent, prompt and guardrail pages link to each other', async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem('app.tenant', 't1'));
  await page.route('**/api/v1/**', async (route) => {
    const path = new URL(route.request().url()).pathname.replace('/api/v1', '');
    if (path === '/me') return route.fulfill({ json: identity });
    if (path === '/tenant/ai/agent')
      return route.fulfill({
        json: {
          configured: true,
          agent: {
            id: 'a1',
            name: 'Helix',
            isDefault: false,
            avatar: { kind: 'preset', preset: 'bot-1', uploadUrl: null },
            tone: 'professional',
            activePrompt: {
              version: 1,
              updatedAt: '2026-07-16T10:12:00Z',
              updatedBy: 'Dana',
              excerpt: 'Hi',
            },
            businessRules: [],
            escalationRules: [],
            enabledChannels: ['web_chat'],
            providerSelection: { provider: 'openai', model: 'gpt-4', stale: false },
            version: 1,
            updatedAt: '2026-07-16T00:00:00Z',
          },
        },
      });
    if (path === '/tenant/ai/agent/options')
      return route.fulfill({
        json: {
          tones: ['professional'],
          channels: ['web_chat'],
          avatarPresets: ['bot-1'],
          providers: [],
        },
      });
    if (path === '/tenant/ai/guardrails')
      return route.fulfill({
        json: {
          outputPersonalData: 'redact',
          outputLinks: 'off',
          linkAllowlist: [],
          maskProviderInput: false,
          abuseAction: 'off',
          abuseTerms: [],
          version: 1,
        },
      });
    return route.fulfill({
      status: 404,
      json: { code: 'not_found', status: 404, detail: 'Not found' },
    });
  });
  await page.goto('/tenant/ai-agent');
  await page.getByRole('tab', { name: 'Prompt' }).click();
  await page.getByRole('link', { name: 'Guardrail settings' }).click();
  await expect(page).toHaveURL(/\/tenant\/ai-agent\/guardrails$/);
  await page.getByRole('link', { name: 'Manage the system prompt' }).click();
  await expect(page).toHaveURL(/\/tenant\/ai-agent\/prompt$/);
  await page.getByRole('link', { name: 'Guardrail settings' }).click();
  await expect(page).toHaveURL(/\/tenant\/ai-agent\/guardrails$/);
  await page.getByRole('link', { name: 'Back to AI Agent' }).click();
  await expect(page).toHaveURL(/\/tenant\/ai-agent$/);
});
