# Retention module

The layered `retention` module owns tenant policy state and safe batch outcome history. The
conversation and message owner performs content scrubbing through its public retention interface.

## Available category

`conversations_messages` and `attachments` are available. Enabling or shortening a policy is
pending for at least 24 hours and can be cancelled. Disabling or lengthening applies immediately.
All policy writes, activation and cancellation are written through the normal audit path.

Conversation content expiry preserves conversation/message structure and analytics timestamps. It
redacts message bodies and removes citations after checking customer and conversation holds under
customer-before-conversation locks. `open` and `pending` conversations are excluded. The age
anchor is `GREATEST(closed_at, last_activity_at)`; reopening clears the processed marker.

The `attachments` category uses the parent conversation age anchor and only processes stored media
on old, resolved or closed conversations without a customer or conversation hold. It commits a
durable intent before calling object storage, holds no database row locks during that call, treats
NotFound as success, and removes the locator in a fresh tenant transaction. Storage failures keep
the locator and retry with capped exponential backoff. Existing intents finish even if the category
is disabled after the object operation begins. Attachment keys must exactly match
`whatsapp-media/{tenant_id}/{attachment_id}`; outcomes and logs contain no key or filename.

Customer erasure continues to remove attachments with pending retention intents. Both operations
are idempotent: whichever deletes the object first leaves the other with a successful NotFound or
missing-row result.

## Owned tables

- `tenant_retention_policies`: tenant-scoped policy and current/pending state with RLS.
- `retention_batch_outcomes`: safe category, cutoff, counts, status and error code with RLS.

## Worker

`run` uses the audited `xtenant.retention_claim` function to acquire one tenant/category lease
with a fencing token. It re-reads the policy inside a tenant Unit of Work and calls the conversation
owner with a fixed maximum of 100 conversations. Outcome rows contain no customer content or
storage keys.
