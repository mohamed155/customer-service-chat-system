import { expect, test } from './support/test';
import { noPlatformAccess } from './support/platform-access';

const kinds = [
  'escalation.new',
  'conversation.assigned',
  'ai.response_failed',
  'tool.approval_required',
] as const;

const preferences = kinds.map((kind) => ({
  kind,
  enabled: true,
  mode: 'immediate',
  source: 'member',
}));

const identity = {
  id: 'member-1',
  email: 'agent@example.test',
  displayName: 'Alex Agent',
  platformRole: null,
  platformPermissions: [],
  staffTenantPermissions: null,
  memberships: [
    {
      tenantId: 'tenant-1',
      tenantName: 'Acme Support',
      tenantSlug: 'acme-support',
      role: 'agent',
      permissions: ['overview.view', 'settings.view'],
    },
  ],
};

test('public unsubscribe removes the token and posts exactly once', async ({ page }) => {
  let finishRequest: (() => Promise<void>) | undefined;
  const requests: { method: string; body: unknown }[] = [];
  await page.route('**/api/v1/**', async (route) => {
    const path = new URL(route.request().url()).pathname.replace('/api/v1', '');
    if (path !== '/notification-emails/unsubscribe') {
      return route.fulfill({
        status: 401,
        contentType: 'application/json',
        body: JSON.stringify({
          error: { code: 'unauthenticated', message: 'Sign in', details: [] },
        }),
      });
    }
    requests.push({ method: route.request().method(), body: route.request().postDataJSON() });
    await new Promise<void>((resolve) => {
      finishRequest = async () => {
        await route.fulfill({ status: 204 });
        resolve();
      };
    });
  });

  await page.goto('/unsubscribe?token=abc');
  await expect(page).toHaveURL(/\/unsubscribe$/);
  await expect(page.getByRole('heading', { name: 'Stop these emails?' })).toBeVisible();
  await page.waitForLoadState('networkidle');
  expect(requests).toEqual([]);
  expect(await page.locator('body').innerText()).not.toContain('abc');
  await page.getByRole('button', { name: 'Unsubscribe' }).evaluate((button) => {
    button.dispatchEvent(new MouseEvent('click', { bubbles: true }));
    button.dispatchEvent(new MouseEvent('click', { bubbles: true }));
  });
  await expect.poll(() => requests.length).toBe(1);
  expect(requests).toEqual([{ method: 'POST', body: { token: 'abc' } }]);
  await finishRequest?.();
  await expect(page.getByRole('status')).toContainText('You will no longer get these emails');
  await page.reload();
  await expect(page.getByText('This unsubscribe link is incomplete')).toBeVisible();
  expect(requests).toHaveLength(1);
});

test('rate limited unsubscribe can be retried successfully', async ({ page }) => {
  let calls = 0;
  await page.route('**/api/v1/**', async (route) => {
    const path = new URL(route.request().url()).pathname.replace('/api/v1', '');
    if (path !== '/notification-emails/unsubscribe') {
      return route.fulfill({
        status: 401,
        contentType: 'application/json',
        body: JSON.stringify({
          error: { code: 'unauthenticated', message: 'Sign in', details: [] },
        }),
      });
    }
    calls += 1;
    await route.fulfill({ status: calls === 1 ? 429 : 204 });
  });

  await page.goto('/unsubscribe?token=retry-token');
  await expect(page.getByRole('heading', { name: 'Stop these emails?' })).toBeVisible();
  expect(calls).toBe(0);
  await page.getByRole('button', { name: 'Unsubscribe' }).click();
  await expect(page.getByRole('alert')).toContainText('Please try again shortly');
  await page.getByRole('button', { name: 'Try again' }).click();
  await expect(page.getByRole('status')).toContainText('You will no longer get these emails');
  expect(calls).toBe(2);
});

test('notification preferences save only the changed kind', async ({ page }) => {
  let putBody: unknown;
  await page.route('**/api/v1/**', async (route) => {
    const request = route.request();
    const path = new URL(request.url()).pathname.replace('/api/v1', '');
    if (path === '/me') {
      return route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify(identity),
      });
    }
    if (path === '/platform/access-session') return noPlatformAccess(route);
    if (path === '/notification-preferences' && request.method() === 'GET') {
      return route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ data: { preferences, emailStatus: { suppressed: false } } }),
      });
    }
    if (path === '/notification-preferences' && request.method() === 'PUT') {
      putBody = request.postDataJSON();
      const changes = (
        putBody as { preferences: { kind: string; enabled: boolean; mode: string }[] }
      ).preferences;
      const saved = preferences.map((preference) => {
        const change = changes.find((item) => item.kind === preference.kind);
        return change ? { ...preference, ...change } : preference;
      });
      return route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ data: { preferences: saved, emailStatus: { suppressed: false } } }),
      });
    }
    return route.fulfill({ status: 404, contentType: 'application/json', body: '{}' });
  });

  await page.goto('/tenant/settings/notifications');
  await expect(page.getByRole('heading', { name: 'Email notification preferences' })).toBeVisible();
  await page.locator('input[type="checkbox"]').first().uncheck();
  await page.getByRole('button', { name: 'Save preferences' }).click();
  await expect(page.getByRole('status')).toContainText('Your changes have been saved');
  expect(putBody).toEqual({
    preferences: [{ kind: 'escalation.new', enabled: false, mode: 'immediate' }],
  });
});

test('captured email unsubscribe link turns its preference off in the member page', async ({
  page,
}) => {
  const token = 'captured-template-token';
  const emailFixture = {
    headers: {
      // Mirrors templates.rs unsubscribe_page_link: /unsubscribe?token=<percent-encoded token>.
      'List-Unsubscribe': `<${new URL(`/unsubscribe?token=${encodeURIComponent(token)}`, 'http://dashboard.test')}>`,
    },
  };
  const capturedUrl = new URL(emailFixture.headers['List-Unsubscribe'].slice(1, -1));
  const memberIdentity = {
    ...identity,
    memberships: [
      {
        ...identity.memberships[0],
        permissions: ['overview.view'],
      },
    ],
  };
  let unsubscribed = false;

  await page.route('**/api/v1/**', async (route) => {
    const request = route.request();
    const path = new URL(request.url()).pathname.replace('/api/v1', '');
    if (path === '/me') {
      return route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify(memberIdentity),
      });
    }
    if (path === '/platform/access-session') return noPlatformAccess(route);
    if (path === '/notification-emails/unsubscribe' && request.method() === 'POST') {
      expect(request.postDataJSON()).toEqual({ token });
      unsubscribed = true;
      return route.fulfill({ status: 204 });
    }
    if (path === '/notification-preferences' && request.method() === 'GET') {
      const currentPreferences = preferences.map((preference) =>
        unsubscribed && preference.kind === 'conversation.assigned'
          ? { ...preference, enabled: false }
          : preference,
      );
      return route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({
          data: { preferences: currentPreferences, emailStatus: { suppressed: false } },
        }),
      });
    }
    return route.fulfill({ status: 404, contentType: 'application/json', body: '{}' });
  });

  await page.goto(`${capturedUrl.pathname}${capturedUrl.search}`);
  await expect(page.getByRole('heading', { name: 'Stop these emails?' })).toBeVisible();
  await page.getByRole('button', { name: 'Unsubscribe' }).click();
  await expect(page.getByRole('status')).toContainText('You will no longer get these emails');
  expect(unsubscribed).toBe(true);

  await page.getByRole('link', { name: 'Manage notification settings' }).click();
  await expect(page.getByRole('heading', { name: 'Email notification preferences' })).toBeVisible();
  const assignmentRow = page.locator('.row').filter({ hasText: 'Conversation assigned' });
  await expect(assignmentRow.locator('input[type="checkbox"]')).not.toBeChecked();

  await page.getByRole('button', { name: 'User menu' }).click();
  const preferencesLink = page.getByRole('menuitem', { name: 'Email notification preferences' });
  await expect(preferencesLink).toHaveAttribute('href', '/tenant/settings/notifications');
  await preferencesLink.click();
  await expect(page).toHaveURL(/\/tenant\/settings\/notifications$/);
});
