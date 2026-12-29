import type { components } from './generated/api';

type Schemas = components['schemas'];

export type GuardrailSettings = Schemas['GuardrailSettings'];
export type GuardrailSettingsPayload = Schemas['GuardrailSettingsPayload'];
export type ActivePromptSummary = Schemas['ActivePromptSummary'];
export type AgentDetail = Omit<
  Schemas['AgentDetail'],
  'id' | 'version' | 'updatedAt' | 'activePrompt' | 'avatar' | 'providerSelection'
> & {
  id: string | null;
  version: number | null;
  updatedAt: string | null;
  activePrompt: ActivePromptSummary | null;
  avatar: AvatarInfo;
  providerSelection: ProviderSelectionInfo;
};
export type AgentConfigResponse = Omit<Schemas['AgentConfigResponse'], 'agent'> & {
  agent: AgentDetail;
};
export type AvatarInfo = Omit<Schemas['AvatarInfo'], 'kind' | 'preset' | 'uploadUrl'> & {
  kind: 'preset' | 'upload';
  preset: string | null;
  uploadUrl: string | null;
};
export type EscalationRuleDetail = Schemas['EscalationRuleDetail'];
export type ProviderSelectionInfo = Omit<Schemas['ProviderSelectionInfo'], 'provider' | 'model'> & {
  provider: string | null;
  model: string | null;
};
export type AgentConfigPayload = Schemas['AgentConfigPayload'];
export type EscalationRulePayload = Schemas['EscalationRulePayload'];
export type ProviderOption = Schemas['ProviderOption'];
export type LimitsInfo = Schemas['LimitsInfo'];
export type AgentOptionsResponse = Omit<Schemas['AgentOptionsResponse'], 'aiLayerDefault'> & {
  aiLayerDefault: Schemas['AiLayerDefaultInfo'] | null;
};
export type AvatarUpdateResponse = Omit<Schemas['AvatarUpdateResponse'], 'avatar'> & {
  avatar: AvatarInfo;
};
export type PromptVariable = Schemas['VariableDto'];
export type PromptLimits = Schemas['LimitsDto'];
export type PromptBootstrapResponse = Omit<Schemas['PromptBootstrapResponse'], 'prompt'> & {
  prompt: Omit<Schemas['PromptSummaryDto'], 'updatedAt' | 'updatedBy'> & {
    updatedAt: string | null;
    updatedBy: string | null;
  };
};
export type PromptSavePayload = Schemas['PromptSavePayload'];
export type PromptSaveResponse = Omit<
  Schemas['PromptSaveResponse'],
  'updatedAt' | 'updatedBy' | 'restoredFrom'
> & {
  updatedAt: string | null;
  updatedBy: string | null;
  restoredFrom: number | null;
};
export type PromptVersionListItem = Omit<
  Schemas['PromptVersionListItemDto'],
  'changeNote' | 'restoredFrom'
> & {
  changeNote: string | null;
  restoredFrom: number | null;
};
export type PromptVersionListResponse = Omit<Schemas['PromptVersionListResponse'], 'items'> & {
  items: PromptVersionListItem[];
};
export type PromptVersionDetail = Omit<
  Schemas['PromptVersionDetailResponse'],
  'changeNote' | 'restoredFrom'
> & {
  changeNote: string | null;
  restoredFrom: number | null;
};
export type RestorePayload = Schemas['RestorePayload'];

export function avatarInfoFromWire(wire: Schemas['AvatarInfo']): AvatarInfo {
  return {
    kind: wire.kind === 'preset' ? 'preset' : 'upload',
    preset: wire.preset ?? null,
    uploadUrl: wire.uploadUrl ?? null,
  };
}

export function agentDetailFromWire(wire: Schemas['AgentDetail']): AgentDetail {
  return {
    ...wire,
    id: wire.id ?? null,
    version: wire.version ?? null,
    updatedAt: wire.updatedAt ?? null,
    activePrompt: wire.activePrompt ?? null,
    avatar: avatarInfoFromWire(wire.avatar),
    providerSelection: {
      ...wire.providerSelection,
      provider: wire.providerSelection.provider ?? null,
      model: wire.providerSelection.model ?? null,
    },
  };
}

export function agentConfigResponseFromWire(
  wire: Schemas['AgentConfigResponse'],
): AgentConfigResponse {
  return { ...wire, agent: agentDetailFromWire(wire.agent) };
}

export function agentOptionsResponseFromWire(
  wire: Schemas['AgentOptionsResponse'],
): AgentOptionsResponse {
  return { ...wire, aiLayerDefault: wire.aiLayerDefault ?? null };
}

export function avatarUpdateResponseFromWire(
  wire: Schemas['AvatarUpdateResponse'],
): AvatarUpdateResponse {
  return { ...wire, avatar: avatarInfoFromWire(wire.avatar) };
}

export function promptBootstrapResponseFromWire(
  wire: Schemas['PromptBootstrapResponse'],
): PromptBootstrapResponse {
  return {
    ...wire,
    prompt: {
      ...wire.prompt,
      updatedAt: wire.prompt.updatedAt ?? null,
      updatedBy: wire.prompt.updatedBy ?? null,
    },
  };
}

export function promptSaveResponseFromWire(
  wire: Schemas['PromptSaveResponse'],
): PromptSaveResponse {
  return {
    ...wire,
    updatedAt: wire.updatedAt ?? null,
    updatedBy: wire.updatedBy ?? null,
    restoredFrom: wire.restoredFrom ?? null,
  };
}

export function promptVersionListResponseFromWire(
  wire: Schemas['PromptVersionListResponse'],
): PromptVersionListResponse {
  return {
    ...wire,
    items: wire.items.map((item) => ({
      ...item,
      changeNote: item.changeNote ?? null,
      restoredFrom: item.restoredFrom ?? null,
    })),
  };
}

export function promptVersionDetailFromWire(
  wire: Schemas['PromptVersionDetailResponse'],
): PromptVersionDetail {
  return {
    ...wire,
    changeNote: wire.changeNote ?? null,
    restoredFrom: wire.restoredFrom ?? null,
  };
}
