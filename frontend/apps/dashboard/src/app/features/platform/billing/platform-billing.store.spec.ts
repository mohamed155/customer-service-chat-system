import { TestBed } from '@angular/core/testing';
import { of, Subject, throwError } from 'rxjs';
import { PlatformPlan, PlatformSubscriptionRow } from '../../../core/api/tenant-api.models';
import { PlatformBillingApiService } from './platform-billing-api.service';
import { PlatformBillingStore } from './platform-billing.store';

const MOCK_PLANS: PlatformPlan[] = [
  {
    id: 'plan-1',
    name: 'Starter',
    monthlyPriceCents: 9900,
    tokenAllowance: 10000,
    conversationAllowance: 100,
    isDefault: true,
    status: 'active',
    providerPriceId: null,
  },
  {
    id: 'plan-2',
    name: 'Professional',
    monthlyPriceCents: 29900,
    tokenAllowance: 100000,
    conversationAllowance: 500,
    isDefault: false,
    status: 'active',
    providerPriceId: null,
  },
];

const MOCK_SUBSCRIPTIONS: PlatformSubscriptionRow[] = [
  {
    tenantId: 't-1',
    tenantName: 'Acme Corp',
    planId: 'plan-1',
    planName: 'Starter',
    planIsDefault: true,
    status: 'active',
    explicit: true,
  },
  {
    tenantId: 't-2',
    tenantName: 'Globex Inc',
    planId: 'plan-2',
    planName: 'Professional',
    planIsDefault: false,
    status: 'active',
    explicit: false,
  },
];

const MOCK_ISSUE = {
  id: 'issue-1',
  event_id: 'evt_01',
  event_type: 'subscription.updated',
  state: 'failed',
  created_at: '2026-01-01T00:00:00Z',
  error_code: 'provider_error',
};

function setupApiMocks() {
  const getPlans = vi.fn().mockReturnValue(of({ data: MOCK_PLANS }));
  const createPlan = vi.fn().mockReturnValue(of({ data: MOCK_PLANS[0] }));
  const updatePlanStatus = vi
    .fn()
    .mockReturnValue(of({ data: { ...MOCK_PLANS[0], status: 'retired' } }));
  const getSubscriptions = vi.fn().mockReturnValue(of({ data: MOCK_SUBSCRIPTIONS }));
  const putSubscription = vi
    .fn()
    .mockReturnValue(of({ data: { tenantId: 't-1', planId: 'plan-2', status: 'active' } }));
  const getIssues = vi
    .fn()
    .mockReturnValue(of({ data: { items: [MOCK_ISSUE], next_cursor: null } }));
  const linkProviderPrice = vi
    .fn()
    .mockReturnValue(of({ data: { ...MOCK_PLANS[0], providerPriceId: 'pri_01' } }));
  const retryIssue = vi.fn().mockReturnValue(of({ data: undefined }));

  TestBed.configureTestingModule({
    providers: [
      PlatformBillingStore,
      {
        provide: PlatformBillingApiService,
        useValue: {
          getPlans,
          createPlan,
          updatePlanStatus,
          getSubscriptions,
          putSubscription,
          getIssues,
          linkProviderPrice,
          retryIssue,
        },
      },
    ],
  });

  return {
    getPlans,
    createPlan,
    updatePlanStatus,
    getSubscriptions,
    putSubscription,
    getIssues,
    linkProviderPrice,
    retryIssue,
  };
}

describe('PlatformBillingStore', () => {
  describe('loadAll', () => {
    it('populates plans and subscriptions', async () => {
      const { getPlans, getSubscriptions } = setupApiMocks();
      const store = TestBed.inject(PlatformBillingStore);
      await vi.waitFor(() => {
        expect(store.plans()).toEqual(MOCK_PLANS);
        expect(store.subscriptions()).toEqual(MOCK_SUBSCRIPTIONS);
        expect(store.loading()).toBe(false);
      });
      expect(getPlans).toHaveBeenCalledTimes(1);
      expect(getSubscriptions).toHaveBeenCalledTimes(1);
    });

    it('sets error when getPlans fails', async () => {
      setupApiMocks();
      const getPlans = TestBed.inject(PlatformBillingApiService).getPlans as ReturnType<
        typeof vi.fn
      >;
      getPlans.mockReturnValue(throwError(() => new Error('API error')));
      const store = TestBed.inject(PlatformBillingStore);
      await vi.waitFor(() => {
        expect(store.error()).toMatchObject({ code: 'unknown_error' });
        expect(store.loading()).toBe(false);
      });
    });
  });

  describe('createPlan', () => {
    it('calls API and appends plan to list', async () => {
      const { createPlan } = setupApiMocks();
      const store = TestBed.inject(PlatformBillingStore);
      await vi.waitFor(() => expect(store.plans().length).toBe(2));

      store.createPlan({
        name: 'Enterprise',
        monthlyPriceCents: 99900,
      });
      await vi.waitFor(() => {
        expect(store.plans().length).toBe(3);
        expect(store.saving()).toBe(false);
      });
      expect(createPlan).toHaveBeenCalledTimes(1);
    });
  });

  describe('retirePlan / activatePlan', () => {
    it('retirePlan calls API and updates plan status', async () => {
      const { updatePlanStatus } = setupApiMocks();
      updatePlanStatus.mockReturnValue(of({ data: { ...MOCK_PLANS[0], status: 'retired' } }));
      const store = TestBed.inject(PlatformBillingStore);
      await vi.waitFor(() => expect(store.plans().length).toBe(2));

      store.retirePlan('plan-1');
      await vi.waitFor(() => {
        const plan = store.plans().find((p) => p.id === 'plan-1');
        expect(plan?.status).toBe('retired');
        expect(store.saving()).toBe(false);
      });
      expect(updatePlanStatus).toHaveBeenCalledWith('plan-1', 'retired');
    });

    it('activatePlan calls API and updates plan status', async () => {
      const { updatePlanStatus } = setupApiMocks();
      updatePlanStatus.mockReturnValue(of({ data: { ...MOCK_PLANS[0], status: 'active' } }));
      const store = TestBed.inject(PlatformBillingStore);
      await vi.waitFor(() => expect(store.plans().length).toBe(2));

      store.activatePlan('plan-1');
      await vi.waitFor(() => {
        const plan = store.plans().find((p) => p.id === 'plan-1');
        expect(plan?.status).toBe('active');
        expect(store.saving()).toBe(false);
      });
      expect(updatePlanStatus).toHaveBeenCalledWith('plan-1', 'active');
    });
  });

  describe('assignSubscription', () => {
    it('calls API and reloads subscriptions', async () => {
      const { putSubscription, getSubscriptions } = setupApiMocks();
      const store = TestBed.inject(PlatformBillingStore);
      await vi.waitFor(() => expect(store.subscriptions().length).toBe(2));

      store.assignSubscription('t-1', 'plan-2', undefined as unknown as string);
      await vi.waitFor(() => {
        expect(store.saving()).toBe(false);
      });
      expect(putSubscription).toHaveBeenCalledWith('t-1', {
        planId: 'plan-2',
        status: undefined,
      });
      expect(getSubscriptions).toHaveBeenCalledTimes(2);
    });
  });

  describe('provider billing actions', () => {
    it('tracks first-page issue loading until the response arrives', async () => {
      const response = new Subject<{
        data: { items: (typeof MOCK_ISSUE)[]; next_cursor: string | null };
      }>();
      setupApiMocks();
      const getIssues = TestBed.inject(PlatformBillingApiService).getIssues as ReturnType<
        typeof vi.fn
      >;
      getIssues.mockReturnValue(response);
      const store = TestBed.inject(PlatformBillingStore);
      await vi.waitFor(() => expect(store.issuesLoading()).toBe(true));
      response.next({ data: { items: [MOCK_ISSUE], next_cursor: null } });
      response.complete();
      await vi.waitFor(() => expect(store.issuesLoading()).toBe(false));
      expect(store.issues()).toEqual([MOCK_ISSUE]);
    });

    it('ignores a load-more response requested before a first-page refresh', async () => {
      const stalePage = new Subject<{
        data: { items: (typeof MOCK_ISSUE)[]; next_cursor: string | null };
      }>();
      const { getIssues } = setupApiMocks();
      getIssues
        .mockReturnValueOnce(of({ data: { items: [MOCK_ISSUE], next_cursor: 'cursor-1' } }))
        .mockReturnValueOnce(stalePage)
        .mockReturnValueOnce(
          of({
            data: {
              items: [{ ...MOCK_ISSUE, id: 'fresh', event_id: 'evt_fresh' }],
              next_cursor: null,
            },
          }),
        );
      const store = TestBed.inject(PlatformBillingStore);
      await vi.waitFor(() => expect(store.nextIssueCursor()).toBe('cursor-1'));

      store.loadMoreIssues();
      store.loadIssues();
      await vi.waitFor(() => expect(store.issues()[0]?.id).toBe('fresh'));
      stalePage.next({
        data: {
          items: [{ ...MOCK_ISSUE, id: 'stale', event_id: 'evt_stale' }],
          next_cursor: null,
        },
      });
      stalePage.complete();

      expect(store.issues().map((issue) => issue.id)).toEqual(['fresh']);
      expect(store.nextIssueCursor()).toBeNull();
    });

    it('clears the cursor while refreshing so load-more cannot request a skipped page', async () => {
      const refresh = new Subject<{
        data: { items: (typeof MOCK_ISSUE)[]; next_cursor: string | null };
      }>();
      const { getIssues } = setupApiMocks();
      getIssues
        .mockReturnValueOnce(of({ data: { items: [MOCK_ISSUE], next_cursor: 'cursor-old' } }))
        .mockReturnValueOnce(refresh);
      const store = TestBed.inject(PlatformBillingStore);
      await vi.waitFor(() => expect(store.nextIssueCursor()).toBe('cursor-old'));

      store.loadIssues();
      expect(store.issuesLoading()).toBe(true);
      expect(store.nextIssueCursor()).toBeNull();
      store.loadMoreIssues();
      expect(getIssues).toHaveBeenCalledTimes(2);

      refresh.next({
        data: { items: [{ ...MOCK_ISSUE, id: 'fresh' }], next_cursor: 'cursor-new' },
      });
      refresh.complete();
      await vi.waitFor(() => expect(store.nextIssueCursor()).toBe('cursor-new'));
      expect(store.issues().map((issue) => issue.id)).toEqual(['fresh']);
    });

    it('loads provider issues on initialization', async () => {
      const { getIssues } = setupApiMocks();
      const store = TestBed.inject(PlatformBillingStore);
      await vi.waitFor(() => expect(store.issues()).toEqual([MOCK_ISSUE]));
      expect(getIssues).toHaveBeenCalledWith();
    });

    it('links a Paddle price and updates the plan', async () => {
      const { linkProviderPrice } = setupApiMocks();
      const store = TestBed.inject(PlatformBillingStore);
      await vi.waitFor(() => expect(store.plans().length).toBe(2));
      linkProviderPrice.mockReturnValue(
        of({ data: { ...MOCK_PLANS[0], providerPriceId: 'pri_01' } }),
      );
      store.linkProviderPrice('plan-1', 'pri_01');
      await vi.waitFor(() => expect(store.saving()).toBe(false));
      expect(linkProviderPrice).toHaveBeenCalledWith('plan-1', 'pri_01');
    });

    it('retries an issue and reloads the issue list', async () => {
      const { getIssues, retryIssue } = setupApiMocks();
      const store = TestBed.inject(PlatformBillingStore);
      await vi.waitFor(() => expect(store.issues()).toEqual([MOCK_ISSUE]));
      store.retryIssue('issue-1');
      await vi.waitFor(() => expect(retryIssue).toHaveBeenCalledWith('issue-1'));
      await vi.waitFor(() => expect(getIssues).toHaveBeenCalledTimes(2));
      expect(store.issues()).toEqual([MOCK_ISSUE]);
    });
  });
});
