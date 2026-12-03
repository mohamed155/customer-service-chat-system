import { noPlatformAccess } from './support/platform-access';
import { expect, test } from './support/test';

test('platform billing renders the server DTO response shapes', async ({ page }) => {
  const requests: string[] = [];
  await page.route('**/api/v1/**', async (route) => {
    const url = new URL(route.request().url());
    const path = url.pathname.replace('/api/v1', '');
    if (path === '/me') {
      return route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({
          id: 'finance-user',
          email: 'finance@example.test',
          displayName: 'Finn Finance',
          platformRole: 'finance',
          platformPermissions: [
            'platform.tenants.list',
            'platform.tenants.switch',
            'platform.analytics.view',
            'platform.billing.view',
            'platform.billing.manage',
            'platform.audit.view',
          ],
          memberships: [],
          staffTenantPermissions: null,
        }),
      });
    }
    if (path === '/platform/access-session') return noPlatformAccess(route);
    if (path === '/auth/logout') return route.fulfill({ status: 204 });
    if (path.startsWith('/platform/billing/')) requests.push(`${route.request().method()} ${path}`);
    if (path === '/platform/billing/plans') {
      return route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({
          plans: [
            {
              id: 'plan-free',
              name: 'Free',
              monthly_price_cents: 0,
              token_allowance: 1000,
              conversation_allowance: 10,
              is_default: true,
              status: 'active',
              provider_price_id: null,
            },
          ],
        }),
      });
    }
    if (path === '/platform/billing/subscriptions') {
      return route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({
          subscriptions: [
            {
              tenant_id: '00000000-0000-4000-8000-000000000101',
              tenant_name: 'Northwind Support',
              plan_id: '00000000-0000-4000-8000-000000000201',
              plan_name: 'Free',
              plan_is_default: true,
              status: 'active',
              explicit: true,
            },
          ],
        }),
      });
    }
    if (path === '/platform/billing/issues') {
      return route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({
          items: [
            {
              id: '00000000-0000-4000-8000-000000000301',
              event_id: 'evt_missing_price',
              event_type: 'subscription.updated',
              state: 'unknown_price',
              error_code: 'price_not_found',
              created_at: '2026-12-01T12:00:00Z',
            },
          ],
          next_cursor: null,
        }),
      });
    }
    return route.fulfill({
      status: 404,
      contentType: 'application/json',
      body: JSON.stringify({ code: 'not_found' }),
    });
  });

  await page.goto('/platform/manage-billing');
  await expect(page.getByRole('heading', { name: 'Plan Catalog', exact: true })).toBeVisible();
  const planTable = page.getByRole('table').filter({
    has: page.getByRole('columnheader', { name: 'Name', exact: true }),
  });
  const freePlanRow = planTable.getByRole('row').filter({
    has: page.getByRole('cell', { name: 'Free', exact: true }),
  });
  await expect(freePlanRow.getByRole('cell', { name: 'Free', exact: true })).toBeVisible();

  const subscriptionRow = page.getByRole('row').filter({
    has: page.getByRole('cell', { name: 'Northwind Support', exact: true }),
  });
  await expect(subscriptionRow.getByRole('cell').nth(1)).toHaveText('Free');
  await expect(subscriptionRow.getByRole('cell').nth(2)).toHaveText('Active');

  await expect(
    page.getByRole('heading', { name: 'Paddle provider issues', exact: true }),
  ).toBeVisible();
  const issueRow = page.getByRole('row').filter({
    has: page.getByRole('cell', { name: 'evt_missing_price', exact: true }),
  });
  await expect(issueRow.getByRole('cell').nth(0)).toHaveText('evt_missing_price');
  await expect(issueRow.getByRole('cell').nth(1)).toHaveText('subscription.updated');
  await expect(issueRow.getByRole('cell').nth(2)).toHaveText('Unknown price');
  await expect(issueRow.getByRole('cell').nth(3)).toHaveText('price_not_found');
  expect(requests).toEqual([
    'GET /platform/billing/plans',
    'GET /platform/billing/issues',
    'GET /platform/billing/subscriptions',
  ]);
});
