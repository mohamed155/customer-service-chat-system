import { Permission } from '../authz/permissions';
import type { components } from './generated/api';

type Schemas = components['schemas'];

export type SlaBreachAnalytics = Schemas['SlaBreachAnalytics'];

export type TenantStatus = 'active' | 'suspended';

export type MembershipRole = 'owner' | 'admin' | 'manager' | 'agent' | 'viewer';

export type PlatformRole = 'super_admin' | 'developer' | 'sales' | 'support' | 'finance';

export type TenantPlan = 'trial' | 'starter' | 'professional' | 'enterprise';

export type SlaEntry = Schemas['SlaEntry'];

export interface TenantSummary {
  readonly id: string;
  readonly name: string;
  readonly slug: string;
  readonly status: TenantStatus;
  readonly plan: TenantPlan;
}

export interface MembershipSummary {
  readonly tenantId: string;
  readonly tenantName: string;
  readonly tenantSlug: string;
  readonly role: MembershipRole;
  readonly permissions: Permission[];
}

export interface MeResponse {
  readonly id: string;
  readonly email: string;
  readonly displayName: string;
  readonly platformRole: PlatformRole | null;
  readonly platformPermissions: Permission[];
  readonly staffTenantPermissions: Permission[] | null;
  readonly memberships: MembershipSummary[];
}

// The wire shapes of `/me` and the workspace summaries are the generated ones (`GET /me`,
// `POST /platform/tenants/{id}/switch`). The contract types roles, permissions, status and plan as
// plain strings, and the dashboard works with the narrower unions above, so the one place that
// narrows them is here: a type assertion, because the contract does not list the values. The field
// names and shapes are checked by the compiler against the generated types.

export function membershipFromWire(wire: Schemas['MembershipSummary']): MembershipSummary {
  return {
    tenantId: wire.tenantId,
    tenantName: wire.tenantName,
    tenantSlug: wire.tenantSlug,
    role: wire.role as MembershipRole,
    permissions: wire.permissions as Permission[],
  };
}

export function meFromWire(wire: Schemas['MeResponse']): MeResponse {
  return {
    id: wire.id,
    email: wire.email,
    displayName: wire.displayName,
    platformRole: (wire.platformRole ?? null) as PlatformRole | null,
    platformPermissions: wire.platformPermissions as Permission[],
    staffTenantPermissions: (wire.staffTenantPermissions ?? null) as Permission[] | null,
    memberships: wire.memberships.map(membershipFromWire),
  };
}

export function tenantSummaryFromWire(wire: Schemas['TenantSummary']): TenantSummary {
  return {
    id: wire.id,
    name: wire.name,
    slug: wire.slug,
    status: wire.status as TenantStatus,
    plan: wire.plan as TenantPlan,
  };
}

export interface TenantDirectoryParams {
  readonly cursor?: string;
  readonly limit?: number;
  readonly q?: string;
}

export interface PlatformTenantDetail {
  readonly id: string;
  readonly name: string;
  readonly slug: string;
  readonly status: TenantStatus;
  readonly plan: TenantPlan;
  readonly contactName: string | null;
  readonly contactEmail: string | null;
  readonly createdAt: string;
  readonly updatedAt: string;
}

export interface CreateTenantPayload {
  readonly name: string;
  readonly slug: string;
  readonly plan?: TenantPlan;
  readonly contactName?: string;
  readonly contactEmail?: string;
}

export interface UpdateTenantPayload {
  readonly name?: string;
  readonly slug?: string;
  readonly plan?: TenantPlan;
  readonly status?: TenantStatus;
  readonly contactName?: string | null;
  readonly contactEmail?: string | null;
}

export interface TenantDirectoryQuery {
  readonly q?: string;
  readonly status?: TenantStatus;
  readonly cursor?: string;
  readonly limit?: number;
}

export type MemberStatus = 'active' | 'disabled';

export interface TeamMember {
  readonly id: string;
  readonly userId: string;
  readonly displayName: string;
  readonly email: string;
  readonly role: MembershipRole;
  readonly status: MemberStatus;
  readonly joinedAt: string;
  readonly skills?: Skill[];
  readonly availability?: AvailabilityState;
}

export type InvitationStatus = 'pending' | 'accepted' | 'revoked' | 'expired';

export interface TenantInvitation {
  readonly id: string;
  readonly email: string;
  readonly role: MembershipRole;
  readonly status: InvitationStatus;
  readonly invitedByName: string;
  readonly createdAt: string;
  readonly expiresAt: string;
  readonly emailDeliveryStatus: InvitationDeliveryStatus;
}

export interface CreateInvitationPayload {
  readonly email: string;
  readonly role: MembershipRole;
}

export interface CreateInvitationResponse {
  readonly invitation: TenantInvitation;
  readonly acceptUrl: string;
  readonly emailSent: boolean;
  readonly emailDeliveryStatus: InvitationDeliveryStatus;
}

export type InvitationDeliveryStatus = 'unconfigured' | 'queued' | 'sent' | 'failed';

export interface InvitationDeliveryResponse {
  readonly emailDeliveryStatus: InvitationDeliveryStatus;
}

export interface InvitationPreview {
  readonly tenantName: string;
  readonly email: string;
  readonly role: MembershipRole;
  readonly expiresAt: string;
  readonly accountExists: boolean;
}

export interface AcceptInvitationRequest {
  readonly displayName?: string | null;
  readonly password?: string | null;
}

/** The sign-up body: the generated type, so a change of the contract is a type error here. */
export type SignupRequest = Schemas['SignupRequest'];

export interface PatchMemberPayload {
  readonly role?: MembershipRole;
  readonly status?: MemberStatus;
}

export interface TeamMemberQuery {
  readonly q?: string;
  readonly status?: MemberStatus;
  readonly cursor?: string;
  readonly limit?: number;
}

export interface InvitationQuery {
  readonly status?: InvitationStatus | 'expired';
  readonly cursor?: string;
  readonly limit?: number;
}

export interface ChannelIdentifier {
  readonly id: string;
  readonly channel: 'email' | 'phone' | 'web_chat' | 'whatsapp' | 'telegram';
  readonly identifier: string;
}

export interface Customer {
  readonly id: string;
  readonly version: number;
  readonly displayName: string;
  readonly email: string | null;
  readonly phone: string | null;
  readonly channels: ChannelIdentifier['channel'][];
  readonly createdAt: string;
  readonly updatedAt: string;
  readonly identifiers?: ChannelIdentifier[];
  readonly metadata?: Record<string, string>;
}

export interface CustomerDetail extends Omit<Customer, 'identifiers' | 'metadata'> {
  readonly identifiers: ChannelIdentifier[];
  readonly metadata: Record<string, string>;
  readonly legalHold: boolean;
  readonly legalHoldSince: string | null;
}

export interface ConversationSummary {
  readonly id: string;
  readonly version: number;
  readonly channel: ChannelIdentifier['channel'];
  readonly status: 'open' | 'pending' | 'resolved' | 'closed';
  readonly lastActivityAt: string;
  readonly createdAt: string;
}

export interface CreateCustomerPayload {
  readonly displayName: string;
  readonly email?: string;
  readonly phone?: string;
  readonly identifiers?: Omit<ChannelIdentifier, 'id'>[];
  readonly metadata?: Record<string, string>;
}

export interface UpdateCustomerPayload {
  readonly displayName?: string;
  readonly email?: string | null;
  readonly phone?: string | null;
  readonly identifiers?: Omit<ChannelIdentifier, 'id'>[];
  readonly metadata?: Record<string, string>;
}

export interface UpdateCustomerRequest extends UpdateCustomerPayload {
  readonly version: number;
}

// Wire DTOs matching the backend's snake_case serialization
export interface CustomerWire {
  readonly id: string;
  readonly version: number;
  readonly display_name: string;
  readonly email: string | null;
  readonly phone: string | null;
  readonly channels: readonly string[];
  readonly created_at: string;
  readonly updated_at: string;
}

export interface CustomerDetailWire {
  readonly id: string;
  readonly version: number;
  readonly display_name: string;
  readonly email: string | null;
  readonly phone: string | null;
  readonly channels: readonly string[];
  readonly identifiers: readonly ChannelIdentifierWire[];
  readonly metadata: Record<string, string>;
  readonly legal_hold: boolean;
  readonly legal_hold_since: string | null;
  readonly created_at: string;
  readonly updated_at: string;
}

export interface ChannelIdentifierWire {
  readonly id: string;
  readonly channel: string;
  readonly identifier: string;
}

export interface ConversationSummaryWire {
  readonly id: string;
  readonly version: number;
  readonly channel: string;
  readonly status: string;
  readonly last_activity_at: string;
  readonly created_at: string;
}

export interface CreateCustomerPayloadWire {
  readonly display_name: string;
  readonly email?: string;
  readonly phone?: string;
  readonly identifiers?: readonly { channel: string; identifier: string }[];
  readonly metadata?: Record<string, string>;
}

export interface UpdateCustomerPayloadWire {
  readonly version: number;
  readonly display_name?: string;
  readonly email?: string | null;
  readonly phone?: string | null;
  readonly identifiers?: readonly { channel: string; identifier: string }[];
  readonly metadata?: Record<string, string>;
}

export function customerFromWire(wire: CustomerWire): Customer {
  return {
    id: wire.id,
    version: wire.version,
    displayName: wire.display_name,
    email: wire.email,
    phone: wire.phone,
    channels: [...wire.channels] as Customer['channels'],
    createdAt: wire.created_at,
    updatedAt: wire.updated_at,
  };
}

export function customerDetailFromWire(wire: CustomerDetailWire): CustomerDetail {
  return {
    id: wire.id,
    version: wire.version,
    displayName: wire.display_name,
    email: wire.email,
    phone: wire.phone,
    channels: [...wire.channels] as CustomerDetail['channels'],
    identifiers: wire.identifiers.map((i) => ({
      id: i.id,
      channel: i.channel as ChannelIdentifier['channel'],
      identifier: i.identifier,
    })),
    metadata: { ...wire.metadata },
    legalHold: wire.legal_hold,
    legalHoldSince: wire.legal_hold_since,
    createdAt: wire.created_at,
    updatedAt: wire.updated_at,
  };
}

export type ConversationStatus = 'open' | 'pending' | 'resolved' | 'closed';
export type MessageKind = 'customer' | 'reply' | 'note' | 'ai';

export interface Participant {
  readonly type: 'customer' | 'member';
  readonly id?: string;
  readonly membershipId?: string;
  readonly displayName: string;
  readonly active?: boolean;
}

export interface ConversationDetail extends Conversation {
  readonly participants: readonly Participant[];
  readonly aiHandling?: string | null;
  readonly awaitingAiDecision?: boolean;
  readonly feedback?: {
    readonly rating: number;
    readonly comment: string | null;
    readonly submittedAt: string;
  } | null;
  readonly legalHold: boolean;
  readonly legalHoldSince: string | null;
}

export interface RequiredSkillRef {
  readonly id: string | null;
  readonly name: string;
}

export type EscalationStatus = 'queued' | 'assigned' | 'closed';

export type RoutingReason =
  'skill_match' | 'load_fallback' | 'manual_claim' | 'queue_auto' | 'manual_reassignment';

export interface RoutingInfo {
  readonly reason: RoutingReason;
  readonly matchedSkills: string[];
  readonly assignedMembershipId: string;
  readonly assignedAt: string;
}

export interface Escalation {
  readonly id: string;
  readonly conversationId: string;
  readonly reason: string;
  readonly requiredSkills: RequiredSkillRef[];
  readonly status: EscalationStatus;
  readonly routing: RoutingInfo | null;
  readonly escalatedAt: string;
  readonly closedAt: string | null;
}

export interface QueueEntry {
  readonly escalation: Escalation;
  readonly conversation: {
    readonly id: string;
    readonly channel: string;
    readonly customer: { readonly id: string; readonly name: string };
  };
  readonly waitingSeconds: number;
}

export interface Skill {
  readonly id: string;
  readonly name: string;
  readonly agentCount: number;
}

export function skillFromWire(wire: Schemas['Skill']): Skill {
  return { id: wire.id, name: wire.name, agentCount: wire.agentCount };
}

export function teamMemberFromWire(
  wire: Schemas['TeamMemberWithSkills'] | Schemas['TeamMemberResponse'],
): TeamMember {
  return {
    id: wire.id,
    userId: wire.userId,
    displayName: wire.displayName,
    email: wire.email,
    role: wire.role as MembershipRole,
    status: wire.status as MemberStatus,
    joinedAt: wire.joinedAt,
    ...('skills' in wire
      ? { skills: wire.skills.map(skillFromWire), availability: wire.availability }
      : {}),
  };
}

export function invitationFromWire(
  wire: Schemas['InvitationListItem'] | Schemas['InvitationResponse'],
): TenantInvitation {
  return {
    id: wire.id,
    email: wire.email,
    role: wire.role as MembershipRole,
    status: wire.status as InvitationStatus,
    invitedByName: wire.invitedByName,
    createdAt: wire.createdAt,
    expiresAt: wire.expiresAt,
    emailDeliveryStatus: wire.emailDeliveryStatus as InvitationDeliveryStatus,
  };
}

export function createInvitationFromWire(
  wire: Schemas['CreateInvitationResponse'],
): CreateInvitationResponse {
  return {
    invitation: invitationFromWire(wire.invitation),
    acceptUrl: wire.acceptUrl,
    emailSent: wire.emailSent,
    emailDeliveryStatus: wire.emailDeliveryStatus as InvitationDeliveryStatus,
  };
}

export function invitationDeliveryFromWire(
  wire: Schemas['InvitationDeliveryResponse'],
): InvitationDeliveryResponse {
  return { emailDeliveryStatus: wire.emailDeliveryStatus as InvitationDeliveryStatus };
}

export function invitationPreviewFromWire(
  wire: Schemas['PreviewInvitationResponse'],
): InvitationPreview {
  return {
    tenantName: wire.tenantName,
    email: wire.email,
    role: wire.role as MembershipRole,
    expiresAt: wire.expiresAt,
    accountExists: wire.accountExists,
  };
}

export type AvailabilityState = Schemas['AvailabilityState'];

export type Availability = Schemas['Availability'];

export interface ConversationDetailEscalation extends ConversationDetail {
  readonly escalation: Escalation | null;
}

export interface ConversationDetailEscalationWire extends ConversationDetailWire {
  readonly escalation: Escalation | null;
}

export interface EscalationAssignedEvent {
  readonly v: number;
  readonly escalationId: string;
  readonly conversationId: string;
  readonly reason: string;
  readonly routingReason: RoutingReason;
  readonly matchedSkills: string[];
  readonly assignedAt: string;
}

export interface EscalationQueuedEvent {
  readonly v: number;
  readonly escalationId: string;
  readonly conversationId: string;
  readonly escalatedAt: string;
  readonly requiredSkills: string[];
}

export interface EscalationRemovedEvent {
  readonly v: number;
  readonly escalationId: string;
  readonly cause: string;
}

export interface AvailabilityChangedEvent {
  readonly v: number;
  readonly membershipId: string;
  readonly state: AvailabilityState;
}

// AI conversation SSE event types (from contracts/ai-events-sse.md)
export interface AiMessageStarted {
  readonly conversationId: string;
  readonly generationId: string;
  readonly triggerMessageId: string;
  readonly startedAt: string;
}

export interface AiMessageDelta {
  readonly conversationId: string;
  readonly generationId: string;
  readonly text: string;
}

export interface AiMessageCompleted {
  readonly conversationId: string;
  readonly generationId: string;
  readonly message: Message;
}

export interface AiMessageSuperseded {
  readonly conversationId: string;
  readonly generationId: string;
  readonly reason: 'newer_message' | 'escalated';
}

export interface AiMessageFailed {
  readonly conversationId: string;
  readonly generationId: string;
  readonly category:
    'unavailable' | 'timeout' | 'rate_limited' | 'authentication' | 'invalid_request' | 'internal';
}

export interface Citation {
  readonly knowledgeItemId: string;
  readonly itemTitle: string;
  readonly passageText: string;
  readonly relevanceScore: number;
  readonly itemAvailable: boolean;
  readonly itemType: string | null;
}

export interface MessageAttachment {
  readonly id: string;
  readonly kind: 'image' | 'audio' | 'video' | 'document';
  readonly status: 'pending' | 'stored' | 'failed';
  readonly mimeType: string | null;
  readonly sizeBytes: number | null;
  readonly fileName: string | null;
  readonly url: string | null;
}

export interface MessageDelivery {
  readonly status: 'pending' | 'sent' | 'delivered' | 'read' | 'failed';
  readonly failureReason: string | null;
}

export interface Message {
  readonly id: string;
  readonly kind: MessageKind;
  readonly sender: {
    readonly type: 'customer' | 'member';
    readonly displayName: string;
    readonly membershipId?: string;
  };
  readonly loggedBy: { readonly membershipId: string; readonly displayName: string } | null;
  readonly body: string;
  readonly createdAt: string;
  readonly citations?: readonly Citation[];
  readonly confidence?: { readonly score: number; readonly band: 'high' | 'medium' | 'low' };
  readonly attachments?: readonly MessageAttachment[];
  readonly delivery?: MessageDelivery;
}

export interface AddMessageResponse {
  readonly message: Message;
  readonly conversation: { readonly status: ConversationStatus; readonly lastActivityAt: string };
}

export interface AddMessagePayload {
  readonly kind: MessageKind;
  readonly body: string;
}

export interface PatchConversationPayload {
  readonly version: number;
  readonly status?: ConversationStatus;
  readonly assignedMembershipId?: string | null;
}

export interface CreateConversationPayload {
  readonly customerId: string;
  readonly channel: string;
  readonly message: { readonly body: string };
}
export type AssigneeFilter = 'me' | 'unassigned' | string;

export interface WidgetInstanceRefWire {
  readonly id: string;
  readonly name: string;
}

export interface ConversationWire {
  readonly id: string;
  readonly version: number;
  readonly customer: { readonly id: string; readonly display_name: string };
  readonly channel: string;
  readonly status: ConversationStatus;
  readonly assignee: {
    readonly membership_id: string;
    readonly display_name: string;
    readonly active: boolean;
  } | null;
  readonly last_message: { readonly kind: MessageKind; readonly preview: string } | null;
  readonly last_activity_at: string;
  readonly created_at: string;
  readonly widget_instance?: WidgetInstanceRefWire | null;
  readonly rating?: number | null;
}

export interface ParticipantWire {
  readonly type: string;
  readonly id?: string;
  readonly membership_id?: string;
  readonly display_name: string;
  readonly active?: boolean;
}

export interface ConversationDetailWire extends ConversationWire {
  readonly participants: readonly ParticipantWire[];
  readonly ai_handling?: string | null;
  readonly awaiting_ai_decision?: boolean;
  readonly feedback?: {
    readonly rating: number;
    readonly comment: string | null;
    readonly submitted_at: string;
  } | null;
  readonly legal_hold: boolean;
  readonly legal_hold_since: string | null;
}

export interface CitationWire {
  readonly knowledge_item_id: string;
  readonly item_title: string;
  readonly passage_text: string;
  readonly relevance_score: number;
  readonly item_available: boolean;
  readonly item_type?: string | null;
}

export interface MessageAttachmentWire {
  readonly id: string;
  readonly kind: string;
  readonly status: string;
  readonly mime_type: string | null;
  readonly size_bytes: number | null;
  readonly file_name: string | null;
  readonly url: string | null;
}

export interface MessageDeliveryWire {
  readonly status: string;
  readonly failure_reason: string | null;
}

export interface MessageWire {
  readonly id: string;
  readonly kind: string;
  readonly sender: {
    readonly type: string;
    readonly display_name: string;
    readonly membership_id?: string;
  };
  readonly logged_by: { readonly membership_id: string; readonly display_name: string } | null;
  readonly body: string;
  readonly created_at: string;
  readonly citations?: readonly CitationWire[];
  readonly confidence?: { readonly score: number; readonly band: string };
  readonly attachments?: readonly MessageAttachmentWire[];
  readonly delivery?: MessageDeliveryWire;
}

export interface AddMessageResponseWire {
  readonly message: MessageWire;
  readonly conversation: {
    readonly status: ConversationStatus;
    readonly last_activity_at: string;
    readonly version: number;
  };
}

export interface AddMessagePayloadWire {
  readonly kind: string;
  readonly body: string;
}

export interface PatchConversationPayloadWire {
  readonly version: number;
  readonly status?: string;
  readonly assigned_membership_id?: string | null;
}

export interface CreateConversationPayloadWire {
  readonly customer_id: string;
  readonly channel: string;
  readonly message: { readonly body: string };
}

export interface WidgetInstanceRef {
  readonly id: string;
  readonly name: string;
}

export interface Conversation {
  readonly id: string;
  readonly version: number;
  readonly customer: { readonly id: string; readonly displayName: string };
  readonly channel: string;
  readonly status: ConversationStatus;
  readonly assignee: {
    readonly membershipId: string;
    readonly displayName: string;
    readonly active: boolean;
  } | null;
  readonly lastMessage: { readonly kind: MessageKind; readonly preview: string } | null;
  readonly lastActivityAt: string;
  readonly createdAt: string;
  readonly widgetInstance?: WidgetInstanceRef | null;
  readonly rating?: number | null;
}

export interface ConversationListQuery {
  readonly status?: ConversationStatus | 'all';
  readonly assignee?: string;
  readonly channel?: string;
  readonly escalated?: string;
  readonly cursor?: string;
  readonly limit?: number;
}

export function conversationFromWire(wire: ConversationWire): Conversation {
  return {
    id: wire.id,
    version: wire.version,
    customer: {
      id: wire.customer.id,
      displayName: wire.customer.display_name,
    },
    channel: wire.channel,
    status: wire.status,
    assignee: wire.assignee
      ? {
          membershipId: wire.assignee.membership_id,
          displayName: wire.assignee.display_name,
          active: wire.assignee.active,
        }
      : null,
    lastMessage: wire.last_message
      ? {
          kind: wire.last_message.kind,
          preview: wire.last_message.preview,
        }
      : null,
    lastActivityAt: wire.last_activity_at,
    createdAt: wire.created_at,
    rating: wire.rating !== undefined ? wire.rating : null,
    ...(wire.widget_instance
      ? { widgetInstance: { id: wire.widget_instance.id, name: wire.widget_instance.name } }
      : {}),
  };
}

export function conversationSummaryFromWire(wire: ConversationSummaryWire): ConversationSummary {
  return {
    id: wire.id,
    version: wire.version,
    channel: wire.channel as ConversationSummary['channel'],
    status: wire.status as ConversationSummary['status'],
    lastActivityAt: wire.last_activity_at,
    createdAt: wire.created_at,
  };
}

export function createPayloadToWire(payload: CreateCustomerPayload): CreateCustomerPayloadWire {
  return {
    display_name: payload.displayName,
    ...(payload.email ? { email: payload.email } : {}),
    ...(payload.phone ? { phone: payload.phone } : {}),
    ...(payload.identifiers && payload.identifiers.length > 0
      ? {
          identifiers: payload.identifiers.map((i) => ({
            channel: i.channel,
            identifier: i.identifier,
          })),
        }
      : {}),
    ...(payload.metadata && Object.keys(payload.metadata).length > 0
      ? { metadata: payload.metadata }
      : {}),
  };
}

export function updatePayloadToWire(payload: UpdateCustomerRequest): UpdateCustomerPayloadWire {
  return {
    version: payload.version,
    ...('displayName' in payload ? { display_name: payload.displayName } : {}),
    ...('email' in payload ? { email: payload.email } : {}),
    ...('phone' in payload ? { phone: payload.phone } : {}),
    ...('identifiers' in payload
      ? {
          identifiers: payload.identifiers?.map((i) => ({
            channel: i.channel,
            identifier: i.identifier,
          })),
        }
      : {}),
    ...('metadata' in payload ? { metadata: payload.metadata } : {}),
  };
}

export function participantFromWire(wire: ParticipantWire): Participant {
  return {
    type: wire.type as Participant['type'],
    ...(wire.id ? { id: wire.id } : {}),
    ...(wire.membership_id ? { membershipId: wire.membership_id } : {}),
    displayName: wire.display_name,
    ...(wire.active !== undefined ? { active: wire.active } : {}),
  };
}

export function conversationDetailFromWire(wire: ConversationDetailWire): ConversationDetail {
  return {
    ...conversationFromWire(wire),
    participants: wire.participants.map(participantFromWire),
    aiHandling: wire.ai_handling ?? null,
    awaitingAiDecision: wire.awaiting_ai_decision ?? false,
    feedback: wire.feedback
      ? {
          rating: wire.feedback.rating,
          comment: wire.feedback.comment,
          submittedAt: wire.feedback.submitted_at,
        }
      : null,
    legalHold: wire.legal_hold,
    legalHoldSince: wire.legal_hold_since,
  };
}

export function conversationDetailEscalationFromWire(
  wire: ConversationDetailEscalationWire,
): ConversationDetailEscalation {
  return {
    ...conversationDetailFromWire(wire),
    escalation: wire.escalation,
  };
}

export function citationFromWire(wire: CitationWire): Citation {
  return {
    knowledgeItemId: wire.knowledge_item_id,
    itemTitle: wire.item_title,
    passageText: wire.passage_text,
    relevanceScore: wire.relevance_score,
    itemAvailable: wire.item_available,
    itemType: wire.item_type ?? null,
  };
}

export function messageFromWire(wire: MessageWire): Message {
  return {
    id: wire.id,
    kind: wire.kind as MessageKind,
    sender: {
      type: wire.sender.type as Message['sender']['type'],
      displayName: wire.sender.display_name,
      ...(wire.sender.membership_id ? { membershipId: wire.sender.membership_id } : {}),
    },
    loggedBy: wire.logged_by
      ? { membershipId: wire.logged_by.membership_id, displayName: wire.logged_by.display_name }
      : null,
    body: wire.body,
    createdAt: wire.created_at,
    ...(wire.citations ? { citations: wire.citations.map(citationFromWire) } : {}),
    ...(wire.confidence
      ? {
          confidence: {
            score: wire.confidence.score,
            band: wire.confidence.band as 'high' | 'medium' | 'low',
          },
        }
      : {}),
    ...(wire.attachments
      ? {
          attachments: wire.attachments.map((a) => ({
            id: a.id,
            kind: a.kind as MessageAttachment['kind'],
            status: a.status as MessageAttachment['status'],
            mimeType: a.mime_type,
            sizeBytes: a.size_bytes,
            fileName: a.file_name,
            url: a.url,
          })),
        }
      : {}),
    ...(wire.delivery
      ? {
          delivery: {
            status: wire.delivery.status as MessageDelivery['status'],
            failureReason: wire.delivery.failure_reason,
          },
        }
      : {}),
  };
}

export function addMessagePayloadToWire(payload: AddMessagePayload): AddMessagePayloadWire {
  return { kind: payload.kind, body: payload.body };
}

export function patchPayloadToWire(
  payload: PatchConversationPayload,
): PatchConversationPayloadWire {
  return {
    version: payload.version,
    ...('status' in payload ? { status: payload.status } : {}),
    ...('assignedMembershipId' in payload
      ? { assigned_membership_id: payload.assignedMembershipId }
      : {}),
  };
}

export interface ToolRequest {
  readonly id: string;
  readonly toolName: string;
  readonly toolSource: 'builtin' | 'tenant';
  readonly arguments: unknown;
  readonly status: string;
  readonly approvalRequired: boolean;
  readonly chainIndex: number;
  readonly createdAt: string;
  readonly expiresAt?: string;
  readonly durationMs?: number;
  readonly result?: unknown;
  readonly error?: string;
  readonly decidedByDisplayName?: string;
}

export interface ToolRequestCreatedEvent {
  readonly id: string;
  readonly conversationId: string;
  readonly toolName: string;
  readonly toolSource: string;
  readonly arguments: unknown;
  readonly approvalRequired: boolean;
  readonly expiresAt?: string;
  readonly chainIndex: number;
  readonly createdAt: string;
}

export interface ToolRequestUpdatedEvent {
  readonly id: string;
  readonly conversationId: string;
  readonly status: string;
  readonly decidedByDisplayName?: string;
  readonly durationMs?: number;
  readonly hasResult: boolean;
  readonly error?: string;
}

export interface DecideToolRequestRequest {
  readonly decision: 'approve' | 'deny';
}

// Tool settings types (US4 — tenant tool settings page)
export interface BuiltinToolSetting {
  readonly name: string;
  readonly description: string;
  readonly classification: 'auto' | 'approval';
  readonly enabled: boolean;
  readonly requireApproval: boolean;
  readonly effectiveApproval: boolean;
}

export interface TenantDefinedTool {
  readonly id: string;
  readonly name: string;
  readonly description: string;
  readonly inputSchema: Record<string, unknown>;
  readonly endpointUrl: string;
  readonly hasCredential: boolean;
  readonly classification: 'auto' | 'approval';
  readonly enabled: boolean;
  readonly createdAt: string;
  readonly updatedAt: string;
}

export interface CreateTenantToolPayload {
  readonly name: string;
  readonly description: string;
  readonly inputSchema: Record<string, unknown>;
  readonly endpointUrl: string;
  readonly credential?: string | null;
  readonly classification?: 'auto' | 'approval';
  readonly enabled?: boolean;
}

export interface UpdateTenantToolPayload {
  readonly name?: string;
  readonly description?: string;
  readonly inputSchema?: Record<string, unknown>;
  readonly endpointUrl?: string;
  readonly credential?: string | null;
  readonly classification?: 'auto' | 'approval';
  readonly enabled?: boolean;
}

export interface ToolsSettingsResponse {
  readonly builtin: readonly BuiltinToolSetting[];
  readonly tenantDefined: readonly TenantDefinedTool[];
}

export interface FeedbackSummaryWire {
  readonly average_rating: number | null;
  readonly feedback_count: number;
}

export interface FeedbackSummary {
  readonly averageRating: number | null;
  readonly feedbackCount: number;
}

export function feedbackSummaryFromWire(wire: FeedbackSummaryWire): FeedbackSummary {
  return {
    averageRating: wire.average_rating,
    feedbackCount: wire.feedback_count,
  };
}

export function createConversationPayloadToWire(
  payload: CreateConversationPayload,
): CreateConversationPayloadWire {
  return {
    customer_id: payload.customerId,
    channel: payload.channel,
    message: payload.message,
  };
}

// ── Analytics models (spec 025) ──────────────────────────────────────────────

export interface AnalyticsChannelShare {
  readonly channel: string;
  readonly conversationCount: number;
  readonly share: number;
}

export interface AnalyticsSummary {
  readonly range: { from: string; to: string };
  readonly channel: string | null;
  readonly conversationVolume: number;
  readonly concludedCount: number;
  readonly aiResolutionRate: number | null;
  readonly handoffRate: number | null;
  readonly avgFirstResponseSeconds: number | null;
  readonly avgResponseSeconds: number | null;
  readonly satisfactionAvg: number | null;
  readonly satisfactionCount: number;
  readonly totalTokens: number;
  readonly unattributedTokens: number;
  readonly channels: AnalyticsChannelShare[];
}

export interface AnalyticsTimeseriesDay {
  readonly date: string;
  readonly conversationVolume: number;
  readonly aiResolved: number;
  readonly handedOff: number;
  readonly satisfactionAvg: number | null;
  readonly satisfactionCount: number;
  readonly totalTokens: number;
}

export interface AnalyticsTimeseries {
  readonly range: { from: string; to: string };
  readonly channel: string | null;
  readonly days: AnalyticsTimeseriesDay[];
}

function mapChannelShares(
  channels: Schemas['AnalyticsSummaryDto']['channels'],
): AnalyticsChannelShare[] {
  return channels.map((c) => ({
    channel: c.channel,
    conversationCount: c.conversation_count,
    share: c.share,
  }));
}

export function analyticsSummaryFromWire(wire: Schemas['AnalyticsSummaryDto']): AnalyticsSummary {
  return {
    range: wire.range,
    channel: wire.channel ?? null,
    conversationVolume: wire.conversation_volume,
    concludedCount: wire.concluded_count,
    aiResolutionRate: wire.ai_resolution_rate ?? null,
    handoffRate: wire.handoff_rate ?? null,
    avgFirstResponseSeconds: wire.avg_first_response_seconds ?? null,
    avgResponseSeconds: wire.avg_response_seconds ?? null,
    satisfactionAvg: wire.satisfaction_avg ?? null,
    satisfactionCount: wire.satisfaction_count,
    totalTokens: wire.total_tokens,
    unattributedTokens: wire.unattributed_tokens,
    channels: mapChannelShares(wire.channels),
  };
}

// ── Audit logs (spec 026) ──────────────────────────────────────────

export interface AuditActor {
  kind: string;
  id: string | null;
  displayName: string | null;
  email: string | null;
  isPlatformStaff: boolean;
  deleted: boolean;
}

export interface AuditEntry {
  id: string;
  action: string;
  category: string;
  actor: AuditActor;
  resourceType: string;
  resourceId: string;
  tenantId: string | null;
  platformAccessSessionId?: string | null;
  details: Record<string, unknown>;
  createdAt: string;
}

export interface AuditPagination {
  nextCursor: string | null;
  hasMore: boolean;
}

export interface AuditList {
  data: AuditEntry[];
  pagination: AuditPagination;
}

function detailsRecord(details: unknown): Record<string, unknown> {
  if (details === null || details === undefined) return {};
  if (typeof details === 'object' && !Array.isArray(details)) {
    const prototype = Object.getPrototypeOf(details);
    if (prototype === Object.prototype || prototype === null) {
      return Object.fromEntries(Object.entries(details));
    }
  }
  return { value: details };
}

export function auditListFromWire(wire: Schemas['AuditListResponse']): AuditList {
  return {
    data: wire.data.map((entry) => ({
      id: entry.id,
      action: entry.action,
      category: entry.category,
      actor: {
        kind: entry.actor.kind,
        id: entry.actor.id ?? null,
        displayName: entry.actor.display_name ?? null,
        email: entry.actor.email ?? null,
        isPlatformStaff: entry.actor.is_platform_staff,
        deleted: entry.actor.deleted,
      },
      resourceType: entry.resource_type,
      resourceId: entry.resource_id,
      tenantId: entry.tenant_id ?? null,
      platformAccessSessionId: entry.platform_access_session_id ?? null,
      details: detailsRecord(entry.details),
      createdAt: entry.created_at,
    })),
    pagination: {
      nextCursor: wire.pagination.next_cursor ?? null,
      hasMore: wire.pagination.has_more,
    },
  };
}

export function analyticsTimeseriesFromWire(
  wire: Schemas['AnalyticsTimeseriesDto'],
): AnalyticsTimeseries {
  return {
    range: wire.range,
    channel: wire.channel ?? null,
    days: wire.days.map((d) => ({
      date: d.date,
      conversationVolume: d.conversation_volume,
      aiResolved: d.ai_resolved,
      handedOff: d.handed_off,
      satisfactionAvg: d.satisfaction_avg ?? null,
      satisfactionCount: d.satisfaction_count,
      totalTokens: d.total_tokens,
    })),
  };
}

// ── Notifications (spec 027) ──────────────────────────────────────────

// The notification wire types are the generated ones: the backend's `NotificationDto` is camelCase,
// unlike the snake_case conversation DTOs, and its pagination block is snake_case (`contract.spec.ts`
// still pins the other hand-written wire types to the contract).
export type NotificationWire = Schemas['NotificationDto'];
export type NotificationListWire = Schemas['NotificationListResponse'];

export interface NotificationActor {
  readonly membershipId: string;
  readonly displayName: string;
}

export interface NotificationEntry {
  readonly id: string;
  readonly kind: string;
  readonly state: string;
  readonly title: string;
  readonly body: string | null;
  readonly subjectType: string;
  readonly subjectId: string;
  readonly actor: NotificationActor | null;
  readonly createdAt: string;
  readonly readAt: string | null;
}

export function notificationFromWire(wire: NotificationWire): NotificationEntry {
  return {
    id: wire.id,
    kind: wire.kind,
    state: wire.state,
    title: wire.title,
    body: wire.body ?? null,
    subjectType: wire.subjectType,
    subjectId: wire.subjectId,
    actor: wire.actor
      ? {
          membershipId: wire.actor.membershipId,
          displayName: wire.actor.displayName,
        }
      : null,
    createdAt: wire.createdAt,
    readAt: wire.readAt ?? null,
  };
}

export function notificationListFromWire(wire: NotificationListWire): {
  items: NotificationEntry[];
  hasMore: boolean;
  nextCursor: string | null;
} {
  return {
    items: wire.data.map(notificationFromWire),
    hasMore: wire.pagination.has_more,
    nextCursor: wire.pagination.next_cursor ?? null,
  };
}

// ── Billing (T022) ───────────────────────────────────────────────────────────

export type BillingPlanWire = Schemas['PlanDto'];

export interface BillingPeriodWire {
  readonly start: string;
  readonly end: string;
}

export interface BillingMetricWire {
  readonly used: number;
  readonly allowance: number | null;
  readonly percent: number | null;
  readonly state: string;
}

export interface BillingUsageWire {
  readonly tokens: BillingMetricWire;
  readonly conversations: BillingMetricWire;
}

export type BillingOverviewWire = Schemas['BillingOverviewDto'];

export interface BillingPlan {
  readonly id: string;
  readonly name: string;
  readonly monthlyPriceCents: number;
  readonly tokenAllowance: number | null;
  readonly conversationAllowance: number | null;
  readonly isDefault: boolean;
  readonly status: string;
  readonly providerPriceId: string | null;
}

export interface BillingPeriod {
  readonly start: Date;
  readonly end: Date;
}

export interface BillingMetric {
  readonly used: number;
  readonly allowance: number | null;
  readonly percent: number | null;
  readonly state: string;
}

export interface BillingUsage {
  readonly tokens: BillingMetric;
  readonly conversations: BillingMetric;
}

export interface BillingOverview {
  readonly plan: BillingPlan;
  readonly subscriptionStatus: string;
  readonly subscriptionSource: string;
  readonly pauseAt: Date | null;
  readonly period: BillingPeriod;
  readonly usage: BillingUsage;
  readonly aiPaused: boolean;
  readonly aiPausedReason: string | null;
}

// ── Platform billing types (T047) ─────────────────────────────────────────────

export type PlatformPlanWire = BillingPlanWire;
export type PlatformPlan = BillingPlan;

function planFromWire(wire: BillingPlanWire): BillingPlan {
  return {
    id: wire.id,
    name: wire.name,
    monthlyPriceCents: wire.monthly_price_cents,
    tokenAllowance: wire.token_allowance ?? null,
    conversationAllowance: wire.conversation_allowance ?? null,
    isDefault: wire.is_default,
    status: wire.status,
    providerPriceId: wire.provider_price_id ?? null,
  };
}

export type PlatformSubscriptionRowWire = Schemas['SubscriptionRowDto'];

export interface PlatformSubscriptionRow {
  readonly tenantId: string;
  readonly tenantName: string;
  readonly planId: string;
  readonly planName: string;
  readonly planIsDefault: boolean;
  readonly status: string;
  readonly explicit: boolean;
}

export function platformPlansFromWire(wire: BillingPlanWire[]): BillingPlan[] {
  return wire.map(planFromWire);
}

export function platformSubscriptionsFromWire(
  wire: PlatformSubscriptionRowWire[],
): PlatformSubscriptionRow[] {
  return wire.map((s) => ({
    tenantId: s.tenant_id,
    tenantName: s.tenant_name,
    planId: s.plan_id,
    planName: s.plan_name,
    planIsDefault: s.plan_is_default,
    status: s.status,
    explicit: s.explicit,
  }));
}

export function billingOverviewFromWire(wire: BillingOverviewWire): BillingOverview {
  return {
    plan: planFromWire(wire.plan),
    subscriptionStatus: wire.subscription_status,
    subscriptionSource: wire.subscription_source,
    pauseAt: wire.pause_at ? new Date(wire.pause_at) : null,
    period: {
      start: new Date(wire.period.start),
      end: new Date(wire.period.end),
    },
    usage: {
      tokens: {
        used: wire.usage.tokens.used,
        allowance: wire.usage.tokens.allowance ?? null,
        percent: wire.usage.tokens.percent ?? null,
        state: wire.usage.tokens.state,
      },
      conversations: {
        used: wire.usage.conversations.used,
        allowance: wire.usage.conversations.allowance ?? null,
        percent: wire.usage.conversations.percent ?? null,
        state: wire.usage.conversations.state,
      },
    },
    aiPaused: wire.ai_paused,
    aiPausedReason: wire.ai_paused_reason ?? null,
  };
}
