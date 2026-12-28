import { APP_PATHS } from '../../core/router/app-paths';
import { PAGE_PERMISSIONS } from '../../core/authz/permissions';
import { TENANT_ROUTES } from './tenant.routes';

describe('tenant AI guardrails route', () => {
  it('is lazy-loaded beside the prompt and guarded by ai_agent.view', () => {
    const aiAgentRoute = TENANT_ROUTES.find((route) => route.path === APP_PATHS.tenant.aiAgent);
    const guardrailsRoute = aiAgentRoute?.children?.find((route) => route.path === 'guardrails');

    expect(guardrailsRoute?.canMatch).toBeDefined();
    expect(guardrailsRoute?.data).toEqual({
      pageTitle: 'aiAgentGuardrails',
      requiredPermission: 'ai_agent.view',
    });
    expect(PAGE_PERMISSIONS[APP_PATHS.tenant.aiAgentGuardrails]).toBe('ai_agent.view');
  });
});
