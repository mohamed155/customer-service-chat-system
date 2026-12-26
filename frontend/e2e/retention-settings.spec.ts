import AxeBuilder from '@axe-core/playwright';
import { expect, test } from './support/test';

const tenant = {
  id: 'tenant-retention',
  name: 'Retention Workspace',
  slug: 'retention',
  status: 'active',
  plan: 'professional',
};
const identity = {
  id: 'user-owner',
  email: 'owner@example.test',
  displayName: 'Workspace Owner',
  platformRole: null,
  platformPermissions: [],
  staffTenantPermissions: null,
  memberships: [
    {
      tenantId: tenant.id,
      tenantName: tenant.name,
      tenantSlug: tenant.slug,
      role: 'owner',
      permissions: ['settings.view', 'settings.manage'],
    },
  ],
};

test.describe('retention settings', () => {
  test('shows only available categories and saves all visible policy categories', async ({
    page,
  }) => {
    let submitted: unknown;
    await page.addInitScript((tenantId) => localStorage.setItem('app.tenant', tenantId), tenant.id);
    await page.route('**/api/v1/**', async (route) => {
      const path = new URL(route.request().url()).pathname.replace('/api/v1', '');
      if (path === '/me') return route.fulfill({ json: identity });
      if (path === '/platform/tenants')
        return route.fulfill({ json: { items: [tenant], nextCursor: null } });
      if (path === '/platform/access-session')
        return route.fulfill({
          status: 404,
          json: { code: 'not_found', status: 404, detail: 'No open session' },
        });
      if (path === '/tenant/retention' && route.request().method() === 'GET') {
        return route.fulfill({
          json: {
            availableCategories: ['conversations_messages', 'ai_logs'],
            policies: [
              {
                category: 'conversations_messages',
                enabled: false,
                periodDays: null,
                effectiveAt: null,
                pendingChange: null,
              },
              {
                category: 'ai_logs',
                enabled: true,
                periodDays: 90,
                effectiveAt: null,
                pendingChange: null,
              },
            ],
          },
        });
      }
      if (path === '/tenant/retention/runs')
        return route.fulfill({ json: { items: [], nextCursor: null } });
      if (path === '/tenant/retention' && route.request().method() === 'PUT') {
        submitted = route.request().postDataJSON();
        return route.fulfill({
          json: { availableCategories: ['conversations_messages', 'ai_logs'], policies: [] },
        });
      }
      return route.fulfill({
        status: 404,
        json: { code: 'not_found', status: 404, detail: 'Not found' },
      });
    });

    await page.goto('/tenant/settings/retention');
    await expect(page.getByRole('heading', { name: 'Data retention' })).toBeVisible();
    await expect(page.getByText('Attachments', { exact: true })).toHaveCount(0);
    await expect(page.getByText('Inactive customers', { exact: true })).toHaveCount(0);
    const accessibility = await new AxeBuilder({ page })
      .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'])
      .analyze();
    expect(
      accessibility.violations.filter(
        (violation) => violation.impact === 'serious' || violation.impact === 'critical',
      ),
    ).toEqual([]);
    await page.getByRole('checkbox').first().check();
    await page.getByRole('button', { name: 'Save all categories' }).click();
    await expect
      .poll(() => submitted)
      .toEqual({
        policies: [
          { category: 'conversations_messages', enabled: true, periodDays: 365 },
          { category: 'ai_logs', enabled: true, periodDays: 90 },
        ],
      });
  });

  test('shows a safe conflict when a hold races attachment deletion', async ({ page }) => {
    await page.addInitScript((tenantId) => localStorage.setItem('app.tenant', tenantId), tenant.id);
    await page.route('**/api/v1/**', async (route) => {
      const path = new URL(route.request().url()).pathname.replace('/api/v1', '');
      if (path === '/me') return route.fulfill({ json: identity });
      if (path === '/platform/tenants')
        return route.fulfill({ json: { items: [tenant], nextCursor: null } });
      if (path === '/platform/access-session')
        return route.fulfill({
          status: 404,
          json: { code: 'not_found', status: 404, detail: 'No open session' },
        });
      if (path === '/tenant/retention')
        return route.fulfill({ json: { availableCategories: [], policies: [] } });
      if (path === '/tenant/retention/runs')
        return route.fulfill({ json: { items: [], nextCursor: null } });
      if (path.endsWith('/legal-hold'))
        return route.fulfill({
          status: 409,
          json: {
            code: 'attachment_deletion_in_progress',
            status: 409,
            detail: 'internal detail',
            request_id: 'retention-e2e',
          },
        });
      return route.fulfill({
        status: 404,
        json: { code: 'not_found', status: 404, detail: 'Not found' },
      });
    });
    await page.goto('/tenant/settings/retention');
    await page.getByLabel('Customer or conversation ID').fill('customer-1');
    await page.getByLabel('Requested state').selectOption('held');
    await page.getByRole('button', { name: 'Apply hold change' }).click();
    await expect(
      page.getByText('Retry the hold change after that operation finishes.'),
    ).toBeVisible();
    await expect(page.getByText('internal detail')).toHaveCount(0);
  });

  test('cancels a pending policy change and paginates safe run history', async ({ page }) => {
    let cancelled = false;
    let runPage = 0;
    const run = {
      id: 'run-one',
      category: 'ai_logs',
      cutoff: '2026-01-01T00:00:00Z',
      startedAt: '2026-01-02T00:00:00Z',
      completedAt: null,
      status: 'completed',
      scanned: 2,
      deleted: 0,
      anonymized: 2,
      skipped: 0,
      failed: 0,
    };
    await page.addInitScript((tenantId) => localStorage.setItem('app.tenant', tenantId), tenant.id);
    await page.route('**/api/v1/**', async (route) => {
      const url = new URL(route.request().url());
      const path = url.pathname.replace('/api/v1', '');
      if (path === '/me') return route.fulfill({ json: identity });
      if (path === '/platform/tenants')
        return route.fulfill({ json: { items: [tenant], nextCursor: null } });
      if (path === '/platform/access-session')
        return route.fulfill({
          status: 404,
          json: { code: 'not_found', status: 404, detail: 'No open session' },
        });
      if (path === '/tenant/retention' && route.request().method() === 'GET')
        return route.fulfill({
          json: {
            availableCategories: ['ai_logs'],
            policies: [
              {
                category: 'ai_logs',
                enabled: true,
                periodDays: 90,
                effectiveAt: '2027-01-01T00:00:00Z',
                pendingChange: 'change-1',
              },
            ],
          },
        });
      if (path === '/tenant/retention/pending/change-1' && route.request().method() === 'DELETE') {
        cancelled = true;
        return route.fulfill({ status: 204 });
      }
      if (path === '/tenant/retention/runs') {
        runPage += 1;
        return route.fulfill({
          json: {
            items: [
              { ...run, id: runPage === 1 ? 'run-one' : 'run-two', scanned: runPage === 1 ? 2 : 3 },
            ],
            nextCursor: runPage === 1 ? 'opaque-cursor' : null,
          },
        });
      }
      return route.fulfill({
        status: 404,
        json: { code: 'not_found', status: 404, detail: 'Not found' },
      });
    });
    await page.goto('/tenant/settings/retention');
    await expect(page.getByText(/A policy change is pending and takes effect/)).toBeVisible();
    await page.getByRole('button', { name: 'Cancel pending change' }).click();
    await expect.poll(() => cancelled).toBe(true);
    await expect(
      page.getByText('Scanned 2; deleted 0; anonymized 2; skipped 0; failed 0'),
    ).toBeVisible();
    await page.getByRole('button', { name: 'Load more runs' }).click();
    await expect(
      page.getByText('Scanned 3; deleted 0; anonymized 2; skipped 0; failed 0'),
    ).toBeVisible();
  });

  test('sets and clears a legal hold with the selected subject ID', async ({ page }) => {
    const changes: boolean[] = [];
    await page.addInitScript((tenantId) => localStorage.setItem('app.tenant', tenantId), tenant.id);
    await page.route('**/api/v1/**', async (route) => {
      const path = new URL(route.request().url()).pathname.replace('/api/v1', '');
      if (path === '/me') return route.fulfill({ json: identity });
      if (path === '/platform/tenants')
        return route.fulfill({ json: { items: [tenant], nextCursor: null } });
      if (path === '/platform/access-session')
        return route.fulfill({
          status: 404,
          json: { code: 'not_found', status: 404, detail: 'No open session' },
        });
      if (path === '/tenant/retention')
        return route.fulfill({ json: { availableCategories: [], policies: [] } });
      if (path === '/tenant/retention/runs')
        return route.fulfill({ json: { items: [], nextCursor: null } });
      if (path === '/tenant/customers/customer-1/legal-hold') {
        const body = route.request().postDataJSON() as { held: boolean };
        changes.push(body.held);
        return route.fulfill({
          json: {
            subjectType: 'customer',
            subjectId: 'customer-1',
            held: body.held,
            changedAt: new Date().toISOString(),
          },
        });
      }
      return route.fulfill({
        status: 404,
        json: { code: 'not_found', status: 404, detail: 'Not found' },
      });
    });
    await page.goto('/tenant/settings/retention');
    await page.getByLabel('Customer or conversation ID').fill('customer-1');
    await page.getByLabel('Requested state').selectOption('held');
    await page.getByRole('button', { name: 'Apply hold change' }).click();
    await expect(
      page.getByRole('status').filter({ hasText: 'The legal hold is active.' }),
    ).toBeVisible();
    await page.getByLabel('Requested state').selectOption('clear');
    await page.getByRole('button', { name: 'Apply hold change' }).click();
    await expect(
      page.getByRole('status').filter({ hasText: 'The legal hold is cleared.' }),
    ).toBeVisible();
    await expect.poll(() => changes).toEqual([true, false]);
  });
});
