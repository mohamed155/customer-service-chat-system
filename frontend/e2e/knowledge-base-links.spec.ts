import { expect, test } from './support/test';

const tenant = { id: 'tenant-1', name: 'Acme Support', slug: 'acme-support', status: 'active' };
const permissions = ['overview.view', 'knowledge_base.view', 'knowledge_base.manage'];
const identity = {
  id: 'user-1',
  email: 'owner@acme.test',
  displayName: 'Olivia Owner',
  platformRole: null,
  platformPermissions: [],
  staffTenantPermissions: null,
  memberships: [
    {
      tenantId: tenant.id,
      tenantName: tenant.name,
      tenantSlug: tenant.slug,
      role: 'owner',
      permissions,
    },
  ],
};

const article = {
  id: 'kb-1',
  itemType: 'article',
  title: 'Returns and exchanges',
  status: 'published',
  categoryId: null,
  categoryName: null,
  createdByDisplay: 'Olivia Owner',
  createdAt: '2026-11-16T09:00:00Z',
  updatedAt: '2026-11-16T09:00:00Z',
  tags: ['returns'],
};
const articleDetail = {
  ...article,
  body: '<p>Return items within 30 days.</p>',
  source: 'authored',
  createdByUserId: null,
  document: null,
};

test.beforeEach(async ({ page }) => {
  await page.route('**/api/v1/**', async (route) => {
    const path = new URL(route.request().url()).pathname.replace('/api/v1', '');
    const body =
      path === '/me'
        ? identity
        : path === '/tenant/knowledge/items'
          ? { items: [article], nextCursor: null, hasMore: false }
          : path === '/tenant/knowledge/items/kb-1'
            ? articleDetail
            : path === '/tenant/knowledge/categories'
              ? []
              : { items: [], nextCursor: null, hasMore: false };
    await route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify(body),
    });
  });
});

test('knowledge base links open their intended pages', async ({ page }) => {
  await page.goto('/tenant/knowledge-base');
  await expect(page.getByText(article.title)).toBeVisible();

  await page.getByRole('link', { name: 'New article' }).click();
  await expect(page).toHaveURL('/tenant/knowledge-base/new');
  await expect(page.getByRole('heading', { name: 'New article' })).toBeVisible();

  await page.goto('/tenant/knowledge-base');
  await page.locator('a.detail-link').click();
  await expect(page).toHaveURL('/tenant/knowledge-base/kb-1');
  await expect(page.getByRole('heading', { name: article.title })).toBeVisible();

  await page.goto('/tenant/knowledge-base');
  await page.getByRole('link', { name: 'Edit', exact: true }).click();
  await expect(page).toHaveURL('/tenant/knowledge-base/kb-1/edit');
  await expect(page.getByRole('heading', { name: 'Edit article' })).toBeVisible();

  await page.goto('/tenant/knowledge-base/kb-1');
  await page.getByRole('link', { name: 'Edit' }).click();
  await expect(page).toHaveURL('/tenant/knowledge-base/kb-1/edit');
  await expect(page.getByRole('heading', { name: 'Edit article' })).toBeVisible();
});

test('tenant select back link opens the tenant landing route', async ({ page }) => {
  await page.goto('/tenant/select');
  await page.getByRole('link', { name: 'Back' }).click();
  await expect(page).toHaveURL('/tenant/overview');
  await expect(page.getByRole('heading', { name: 'Overview' })).toBeVisible();
});
