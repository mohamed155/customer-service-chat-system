import type { components } from './generated/api';

type Schemas = components['schemas'];

export interface IntegrationConfigField {
  readonly key: string;
  readonly label: string;
  readonly kind: 'text' | 'secret';
  readonly required: boolean;
}

export interface IntegrationListItem {
  readonly slug: string;
  readonly name: string;
  readonly description: string;
  readonly category: string;
  readonly isAvailable: boolean;
  readonly status: Schemas['ConnectionStatus'];
}

export interface IntegrationList {
  readonly items: IntegrationListItem[];
}

export interface IntegrationSecretRef {
  readonly fieldKey: string;
  readonly hint: string;
}

export interface IntegrationConnection {
  readonly config: Record<string, unknown>;
  readonly secrets: IntegrationSecretRef[];
  readonly webhookUrl: string | null;
  readonly connectedAt: string;
  readonly disconnectedAt: string | null;
}

export interface IntegrationDetail {
  readonly slug: string;
  readonly name: string;
  readonly description: string;
  readonly category: string;
  readonly isAvailable: boolean;
  readonly status: Schemas['ConnectionStatus'];
  readonly configSchema: IntegrationConfigField[];
  readonly connection: IntegrationConnection | null;
}

export interface IntegrationEvent {
  readonly id: string;
  /** Widened on purpose: a newer server's value is shown as sent (integration-labels). */
  readonly eventType: string;
  readonly outcome: string;
  readonly reason: string | null;
  readonly actorMembershipId: string | null;
  readonly createdAt: string;
}

export interface IntegrationEventList {
  readonly data: readonly IntegrationEvent[];
  readonly pagination: {
    readonly nextCursor: string | null;
    readonly hasMore: boolean;
  };
}

export function integrationConfigFieldFromWire(
  wire: Schemas['ConfigFieldDto'],
): IntegrationConfigField {
  return {
    key: wire.key,
    label: wire.label,
    kind: wire.kind === 'text' ? 'text' : 'secret',
    required: wire.required,
  };
}

export function integrationListFromWire(wire: Schemas['IntegrationListResponse']): IntegrationList {
  return {
    items: wire.data.map((item) => ({
      slug: item.slug,
      name: item.name,
      description: item.description,
      category: item.category,
      isAvailable: item.is_available,
      status: item.status,
    })),
  };
}

export function integrationDetailFromWire(
  wire: Schemas['IntegrationDetailDto'],
): IntegrationDetail {
  return {
    slug: wire.slug,
    name: wire.name,
    description: wire.description,
    category: wire.category,
    isAvailable: wire.is_available,
    status: wire.status,
    configSchema: wire.config_schema.map(integrationConfigFieldFromWire),
    connection: wire.connection
      ? {
          config: wire.connection.config,
          secrets: wire.connection.secrets.map((secret) => ({
            fieldKey: secret.field_key,
            hint: secret.hint,
          })),
          webhookUrl: wire.connection.webhook_url ?? null,
          connectedAt: wire.connection.connected_at,
          disconnectedAt: wire.connection.disconnected_at ?? null,
        }
      : null,
  };
}

export function integrationEventListFromWire(
  wire: Schemas['IntegrationEventListResponse'],
): IntegrationEventList {
  return {
    data: wire.data.map((event) => ({
      id: event.id,
      eventType: event.event_type,
      outcome: event.outcome,
      reason: event.reason ?? null,
      actorMembershipId: event.actor_membership_id ?? null,
      createdAt: event.created_at,
    })),
    pagination: {
      nextCursor: wire.pagination.next_cursor ?? null,
      hasMore: wire.pagination.has_more,
    },
  };
}
