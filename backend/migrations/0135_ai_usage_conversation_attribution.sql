-- Attribute every provider call, including tool-chain rounds, to its conversation.
ALTER TABLE ai_usage_records ADD COLUMN conversation_id UUID;
