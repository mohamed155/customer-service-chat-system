# Retention module

The layered `retention` module owns tenant policy state and safe batch outcome history. The
conversation and message owner performs content scrubbing through its public retention interface.

## Available category

Only `conversations_messages` is available in this slice. Enabling or shortening a policy is
pending for at least 24 hours and can be cancelled. Disabling or lengthening applies immediately.
All policy writes, activation and cancellation are written through the normal audit path.

Conversation content expiry preserves conversation/message structure and analytics timestamps. It
redacts message bodies and removes citations after checking customer and conversation holds under
customer-before-conversation locks. `open` and `pending` conversations are excluded. The age
anchor is `GREATEST(closed_at, last_activity_at)`; reopening clears the processed marker.

Attachment rows, filenames, storage keys and object bytes are preserved by this category. The
`attachments` category is not available until its durable intent and object deletion protocol ships.
This keeps attachment data coherent instead of removing a locator without deleting its object.

## Owned tables

- `tenant_retention_policies`: tenant-scoped policy and current/pending state with RLS.
- `retention_batch_outcomes`: safe category, cutoff, counts, status and error code with RLS.

## Worker

`run` uses the audited `xtenant.retention_claim` function to acquire one tenant/category lease
with a fencing token. It re-reads the policy inside a tenant Unit of Work and calls the conversation
owner with a fixed maximum of 100 conversations. Outcome rows contain no customer content or
storage keys.
