import { noPlatformAccess } from './support/platform-access';
import { expect, test } from './support/test';

const tenantId = 'tenant-costs-1';
const report = {
  range: { from: '2026-01-01', to: '2026-01-02' },
  grouping: 'day',
  limit: 500,
  truncated: false,
  generated_at: '2026-01-03T00:00:00Z',
  data: [
    {
      tenant_id: tenantId,
      tenant_name: 'Acme Support',
      tenant_slug: 'acme-support',
      provider: 'openai',
      model: 'gpt-example',
      period_start: '2026-01-01',
      credential_scope: 'platform',
      currency: 'USD',
      cost_micros: 1_250_000,
      input_tokens: 100,
      output_tokens: 50,
      cached_read_tokens: 10,
      cache_write_tokens: 0,
      priced_calls: 1,
      unknown_model_calls: 1,
      not_computed_calls: 0,
    },
  ],
};

test('platform AI costs page loads analytics and submits exact catalog prices', async ({
  page,
}) => {
  const created: unknown[] = [];
  const requestedRanges: Array<{ from: string | null; to: string | null }> = [];
  await page.route('**/api/v1/**', async (route) => {
    const url = new URL(route.request().url());
    const path = url.pathname.replace('/api/v1', '');
    if (path === '/me') {
      return route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({
          id: 'platform-admin',
          email: 'admin@example.test',
          displayName: 'Platform Admin',
          platformRole: 'super_admin',
          platformPermissions: [
            'platform.admin',
            'platform.analytics.view',
            'platform.tenants.list',
          ],
          memberships: [],
          staffTenantPermissions: null,
        }),
      });
    }
    if (path === '/platform/access-session') return noPlatformAccess(route);
    if (path === '/auth/logout') return route.fulfill({ status: 204 });
    if (path === '/platform/analytics/ai-costs' && route.request().method() === 'GET') {
      requestedRanges.push({
        from: url.searchParams.get('from'),
        to: url.searchParams.get('to'),
      });
      return route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify(report),
      });
    }
    if (path === '/platform/ai/prices' && route.request().method() === 'GET') {
      return route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ data: [] }),
      });
    }
    if (path === '/platform/ai/prices' && route.request().method() === 'POST') {
      const body = route.request().postDataJSON() as Record<string, unknown>;
      created.push(body);
      if (created.length === 2) {
        return route.fulfill({
          status: 409,
          contentType: 'application/json',
          body: JSON.stringify({ error: { code: 'conflict', message: 'Duplicate version' } }),
        });
      }
      if (created.length === 3) {
        return route.fulfill({
          status: 422,
          contentType: 'application/json',
          body: JSON.stringify({ error: { code: 'validation_failed', message: 'Invalid rate' } }),
        });
      }
      return route.fulfill({
        status: 201,
        contentType: 'application/json',
        body: JSON.stringify({
          id: 'price-1',
          ...body,
          currency: 'USD',
          created_by: 'admin',
          created_at: '2026-01-01T00:00:00Z',
        }),
      });
    }
    return route.fulfill({ status: 404, contentType: 'application/json', body: '{}' });
  });

  await page.goto('/platform/ai-costs');
  await expect(page.getByRole('heading', { name: 'AI cost analytics' })).toBeVisible();
  await expect(page.getByText(/Totals are incomplete/)).toBeVisible();
  await expect(page.getByText('Platform credential', { exact: true })).toBeVisible();

  await page.getByLabel('From date (inclusive)').fill('2026-01-01');
  await page.getByLabel('To date (inclusive)').fill('2026-01-01');
  await page.getByRole('button', { name: 'Apply range' }).click();
  await expect
    .poll(() => requestedRanges.some(({ from, to }) => from === '2026-01-01' && to === from))
    .toBe(true);

  await page.getByLabel('Exact model name').fill('gpt-example');
  await page.getByLabel('Input USD per million tokens', { exact: true }).fill('12.345678');
  await page.getByLabel('Output USD per million tokens', { exact: true }).fill('0.000001');
  await page.getByLabel('Effective from (UTC)').fill('2026-02-03T04:05');
  await page.getByRole('button', { name: 'Add price version' }).click();

  await expect.poll(() => created.length).toBe(1);
  expect(created[0]).toMatchObject({
    model: 'gpt-example',
    input_micro_usd_per_million: 12_345_678,
    output_micro_usd_per_million: 1,
    effective_from: '2026-02-03T04:05:00.000Z',
  });

  await expect(page.getByLabel('Exact model name')).toHaveValue('');
  await page.getByLabel('Exact model name').fill('gpt-example');
  await page.getByLabel('Input USD per million tokens', { exact: true }).fill('12.345678');
  await page.getByLabel('Output USD per million tokens', { exact: true }).fill('0.000001');
  await page.getByRole('button', { name: 'Add price version' }).click();
  await expect(page.getByText(/A price version already exists/)).toBeVisible();
  await page.getByLabel('Exact model name').fill('gpt-example');
  await page.getByLabel('Input USD per million tokens', { exact: true }).fill('12.345678');
  await page.getByLabel('Output USD per million tokens', { exact: true }).fill('0.000001');
  await page.getByRole('button', { name: 'Add price version' }).click();
  await expect(page.getByText(/The price version is invalid/)).toBeVisible();
});

test('analytics viewers do not load or see the PlatformAdmin price catalog', async ({ page }) => {
  let priceListRequests = 0;
  await page.route('**/api/v1/**', async (route) => {
    const url = new URL(route.request().url());
    const path = url.pathname.replace('/api/v1', '');
    if (path === '/me') {
      return route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({
          id: 'analytics-viewer',
          email: 'viewer@example.test',
          displayName: 'Analytics Viewer',
          platformRole: 'support',
          platformPermissions: ['platform.analytics.view', 'platform.tenants.list'],
          memberships: [],
          staffTenantPermissions: null,
        }),
      });
    }
    if (path === '/platform/access-session') return noPlatformAccess(route);
    if (path === '/auth/logout') return route.fulfill({ status: 204 });
    if (path === '/platform/analytics/ai-costs') {
      return route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ ...report, data: [] }),
      });
    }
    if (path === '/platform/ai/prices') {
      priceListRequests += 1;
      return route.fulfill({ status: 403, contentType: 'application/json', body: '{}' });
    }
    return route.fulfill({ status: 404, contentType: 'application/json', body: '{}' });
  });
  await page.goto('/platform/ai-costs');
  await expect(page.getByRole('heading', { name: 'AI cost analytics' })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'AI price catalog' })).toHaveCount(0);
  expect(priceListRequests).toBe(0);
});
