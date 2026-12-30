import type { components } from './generated/api';
import {
  indexStatusFromWire,
  itemListResponseFromWire,
  knowledgeItemDetailFromWire,
  knowledgeItemSummaryFromWire,
  reindexResponseFromWire,
  setStatusResponseFromWire,
} from './knowledge.models';

type Schemas = components['schemas'];

const summary: Schemas['KnowledgeItemSummaryDto'] = {
  id: 'item-1',
  itemType: 'faq',
  title: 'Question',
  status: 'published',
  createdByDisplay: 'Alice',
  createdAt: '2026-07-01T00:00:00Z',
  updatedAt: '2026-07-02T00:00:00Z',
  tags: [],
};

describe('knowledge wire mappers', () => {
  it('normalizes nullable and omitted summary fields', () => {
    expect(knowledgeItemSummaryFromWire(summary)).toEqual({
      id: 'item-1',
      itemType: 'faq',
      title: 'Question',
      status: 'published',
      categoryId: null,
      categoryName: null,
      createdByDisplay: 'Alice',
      createdAt: '2026-07-01T00:00:00Z',
      updatedAt: '2026-07-02T00:00:00Z',
      tags: [],
    });
  });

  it('omits absent index fields and normalizes explicit null index fields', () => {
    const omitted: Schemas['IndexStatusDto'] = { status: 'indexing', chunkCount: 3 };
    const explicitNulls: Schemas['IndexStatusDto'] = {
      status: 'failed',
      chunkCount: 0,
      failureReason: null,
      lastIndexedAt: null,
    };
    expect(indexStatusFromWire(omitted)).toEqual({ status: 'indexing', chunkCount: 3 });
    expect(indexStatusFromWire(explicitNulls)).toEqual({ status: 'failed', chunkCount: 0 });
  });

  it('maps detail optional fields to app nulls and absent index status to undefined', () => {
    const detail: Schemas['KnowledgeItemDetailDto'] = { ...summary, source: 'uploaded' };
    expect(knowledgeItemDetailFromWire(detail)).toEqual({
      ...knowledgeItemSummaryFromWire(summary),
      body: null,
      source: 'uploaded',
      createdByUserId: null,
      document: null,
    });
  });

  it('normalizes missing cursors in list responses', () => {
    const wire: Schemas['ItemListResponse'] = { items: [summary], hasMore: false };
    expect(itemListResponseFromWire(wire)).toEqual({
      items: [knowledgeItemSummaryFromWire(summary)],
      hasMore: false,
      nextCursor: null,
    });
  });

  it('falls back to safe app values for unknown contract strings', () => {
    const unknownSummary: Schemas['KnowledgeItemSummaryDto'] = {
      ...summary,
      itemType: 'new_type',
      status: 'new_status',
      indexStatus: { status: 'new_index_status', chunkCount: 1 },
    };
    expect(knowledgeItemSummaryFromWire(unknownSummary)).toMatchObject({
      itemType: 'article',
      status: 'draft',
      indexStatus: { status: 'not_indexed' },
    });
    const unknownDetail: Schemas['KnowledgeItemDetailDto'] = {
      ...unknownSummary,
      source: 'new_source',
    };
    expect(knowledgeItemDetailFromWire(unknownDetail).source).toBe('authored');
    const setStatus: Schemas['SetStatusResponse'] = {
      id: 'item-1',
      status: 'new_status',
      changed: false,
      updatedAt: '2026-07-02T00:00:00Z',
    };
    expect(setStatusResponseFromWire(setStatus).status).toBe('draft');
    const reindex: Schemas['ReindexResponse'] = {
      id: 'item-1',
      indexStatus: { status: 'new_status', chunkCount: 0 },
    };
    expect(reindexResponseFromWire(reindex).indexStatus.status).toBe('not_indexed');
  });
});
