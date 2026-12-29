import type { components } from './generated/api';
import {
  agentDetailFromWire,
  agentOptionsResponseFromWire,
  avatarInfoFromWire,
  promptBootstrapResponseFromWire,
  promptSaveResponseFromWire,
  promptVersionDetailFromWire,
  promptVersionListResponseFromWire,
} from './ai-agent.models';

type Schemas = components['schemas'];

describe('AI agent wire mappers', () => {
  it('normalizes omitted and null agent metadata', () => {
    const base: Schemas['AgentDetail'] = {
      isDefault: false,
      name: 'Support agent',
      avatar: { kind: 'preset', preset: 'spark' },
      tone: 'warm',
      businessRules: [],
      escalationRules: [],
      enabledChannels: [],
      providerSelection: { stale: false },
    };

    expect(agentDetailFromWire(base)).toMatchObject({
      id: null,
      version: null,
      updatedAt: null,
      activePrompt: null,
      avatar: { kind: 'preset', preset: 'spark', uploadUrl: null },
      providerSelection: { provider: null, model: null, stale: false },
    });
    expect(
      agentDetailFromWire({
        ...base,
        id: null,
        version: null,
        updatedAt: null,
        activePrompt: null,
      }),
    ).toMatchObject({ id: null, version: null, updatedAt: null, activePrompt: null });
  });

  it('normalizes optional version list metadata', () => {
    const wire: Schemas['PromptVersionListResponse'] = {
      items: [
        {
          versionNumber: 1,
          contentPreview: 'Hello',
          createdAt: '2026-01-01T00:00:00Z',
          createdBy: 'Agent',
          isActive: true,
        },
        {
          versionNumber: 2,
          contentPreview: 'Hello again',
          changeNote: null,
          restoredFrom: null,
          createdAt: '2026-01-02T00:00:00Z',
          createdBy: 'Agent',
          isActive: false,
        },
      ],
      hasMore: false,
    };

    expect(promptVersionListResponseFromWire(wire).items).toMatchObject([
      { changeNote: null, restoredFrom: null },
      { changeNote: null, restoredFrom: null },
    ]);
  });

  it('normalizes missing prompt summary and save metadata to null', () => {
    const bootstrap: Schemas['PromptBootstrapResponse'] = {
      prompt: { exists: false, activeVersion: 0, content: '' },
      variables: [],
      limits: { maxContentLength: 8000, maxChangeNoteLength: 500 },
    };
    const save: Schemas['PromptSaveResponse'] = { version: 1, created: true };
    const detail: Schemas['PromptVersionDetailResponse'] = {
      versionNumber: 1,
      content: 'Hello',
      createdAt: '2026-01-01T00:00:00Z',
      createdBy: 'Agent',
      isActive: true,
    };

    expect(promptBootstrapResponseFromWire(bootstrap).prompt).toMatchObject({
      updatedAt: null,
      updatedBy: null,
    });
    expect(promptSaveResponseFromWire(save)).toMatchObject({
      updatedAt: null,
      updatedBy: null,
      restoredFrom: null,
    });
    expect(promptVersionDetailFromWire(detail)).toMatchObject({
      changeNote: null,
      restoredFrom: null,
    });
    expect(
      promptSaveResponseFromWire({ ...save, updatedAt: null, updatedBy: null, restoredFrom: null }),
    ).toMatchObject({ updatedAt: null, updatedBy: null, restoredFrom: null });
  });

  it('maps unknown avatar kinds to upload and normalizes nullable fields', () => {
    expect(avatarInfoFromWire({ kind: 'future-kind' })).toEqual({
      kind: 'upload',
      preset: null,
      uploadUrl: null,
    });
    expect(avatarInfoFromWire({ kind: 'preset', preset: null, uploadUrl: null })).toEqual({
      kind: 'preset',
      preset: null,
      uploadUrl: null,
    });
  });

  it('normalizes an omitted or null AI layer default', () => {
    const base: Schemas['AgentOptionsResponse'] = {
      tones: [],
      channels: [],
      avatarPresets: [],
      providers: [],
      promptMaxLength: 8000,
      limits: { businessRulesMax: 10, escalationRulesMax: 5 },
    };

    expect(agentOptionsResponseFromWire(base).aiLayerDefault).toBeNull();
    expect(
      agentOptionsResponseFromWire({ ...base, aiLayerDefault: null }).aiLayerDefault,
    ).toBeNull();
  });
});
