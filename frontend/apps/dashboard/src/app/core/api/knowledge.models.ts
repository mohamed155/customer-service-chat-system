import type { components } from './generated/api';

type Schemas = components['schemas'];

export type KnowledgeItemType = 'article' | 'faq' | 'document';
export type KnowledgeItemStatus = 'draft' | 'published' | 'archived';
export type IndexStatusValue =
  'not_indexed' | 'pending' | 'indexing' | 'indexed' | 'failed' | 'not_indexable';

export interface IndexStatus {
  status: IndexStatusValue;
  failureReason?: string;
  lastIndexedAt?: string;
  chunkCount: number;
}

export interface ReindexResponse {
  id: string;
  indexStatus: IndexStatus;
}

export interface KnowledgeItemSummary {
  id: string;
  itemType: KnowledgeItemType;
  title: string;
  status: KnowledgeItemStatus;
  categoryId: string | null;
  categoryName: string | null;
  createdByDisplay: string;
  createdAt: string;
  updatedAt: string;
  tags: string[];
  indexStatus?: IndexStatus;
}

export interface DocumentMeta {
  originalFilename: string;
  contentType: string;
  sizeBytes: number;
  createdAt: string;
}

export interface KnowledgeItemDetail extends KnowledgeItemSummary {
  body: string | null;
  source: 'authored' | 'uploaded';
  createdByUserId: string | null;
  document: DocumentMeta | null;
}

export interface ItemListResponse {
  items: KnowledgeItemSummary[];
  hasMore: boolean;
  nextCursor: string | null;
}

export type CreateItemPayload = Omit<Schemas['CreateItemPayload'], 'itemType'> & {
  itemType: KnowledgeItemType;
};
export type UpdateItemPayload = Omit<Schemas['UpdateItemPayload'], 'categoryId' | 'itemType'> & {
  categoryId?: string | null;
  itemType?: KnowledgeItemType | null;
};
export type SetStatusPayload = Omit<Schemas['SetStatusPayload'], 'status'> & {
  status: KnowledgeItemStatus;
};
export type CreateCategoryPayload = Schemas['CreateCategoryPayload'];
export type RenameCategoryPayload = Schemas['RenameCategoryPayload'];

export interface SetStatusResponse {
  id: string;
  status: KnowledgeItemStatus;
  changed: boolean;
  updatedAt: string;
}

export interface KnowledgeCategory {
  id: string;
  name: string;
  itemCount: number;
  createdAt: string;
  updatedAt: string;
}

export interface ItemFilters {
  type?: KnowledgeItemType;
  status?: KnowledgeItemStatus;
  categoryId?: string;
  tag?: string;
  q?: string;
}

function itemTypeFromWire(value: string): KnowledgeItemType {
  return value === 'faq' || value === 'document' ? value : 'article';
}

function statusFromWire(value: string): KnowledgeItemStatus {
  return value === 'published' || value === 'archived' ? value : 'draft';
}

function sourceFromWire(value: string): KnowledgeItemDetail['source'] {
  return value === 'uploaded' ? 'uploaded' : 'authored';
}

function indexStatusValueFromWire(value: string): IndexStatusValue {
  return value === 'pending' ||
    value === 'indexing' ||
    value === 'indexed' ||
    value === 'failed' ||
    value === 'not_indexable'
    ? value
    : 'not_indexed';
}

export function indexStatusFromWire(wire: Schemas['IndexStatusDto']): IndexStatus {
  return {
    status: indexStatusValueFromWire(wire.status),
    ...(wire.failureReason == null ? {} : { failureReason: wire.failureReason }),
    ...(wire.lastIndexedAt == null ? {} : { lastIndexedAt: wire.lastIndexedAt }),
    chunkCount: wire.chunkCount,
  };
}

export function documentMetaFromWire(wire: Schemas['DocumentMetaDto']): DocumentMeta {
  return {
    originalFilename: wire.originalFilename,
    contentType: wire.contentType,
    sizeBytes: wire.sizeBytes,
    createdAt: wire.createdAt,
  };
}

export function knowledgeItemSummaryFromWire(
  wire: Schemas['KnowledgeItemSummaryDto'],
): KnowledgeItemSummary {
  return {
    id: wire.id,
    itemType: itemTypeFromWire(wire.itemType),
    title: wire.title,
    status: statusFromWire(wire.status),
    categoryId: wire.categoryId ?? null,
    categoryName: wire.categoryName ?? null,
    createdByDisplay: wire.createdByDisplay,
    createdAt: wire.createdAt,
    updatedAt: wire.updatedAt,
    tags: wire.tags,
    ...(wire.indexStatus == null ? {} : { indexStatus: indexStatusFromWire(wire.indexStatus) }),
  };
}

export function knowledgeItemDetailFromWire(
  wire: Schemas['KnowledgeItemDetailDto'],
): KnowledgeItemDetail {
  return {
    ...knowledgeItemSummaryFromWire(wire),
    body: wire.body ?? null,
    source: sourceFromWire(wire.source),
    createdByUserId: wire.createdByUserId ?? null,
    document: wire.document == null ? null : documentMetaFromWire(wire.document),
  };
}

export function itemListResponseFromWire(wire: Schemas['ItemListResponse']): ItemListResponse {
  return {
    items: wire.items.map(knowledgeItemSummaryFromWire),
    hasMore: wire.hasMore,
    nextCursor: wire.nextCursor ?? null,
  };
}

export function setStatusResponseFromWire(wire: Schemas['SetStatusResponse']): SetStatusResponse {
  return {
    id: wire.id,
    status: statusFromWire(wire.status),
    changed: wire.changed,
    updatedAt: wire.updatedAt,
  };
}

export function knowledgeCategoryFromWire(
  wire: Schemas['KnowledgeCategoryDto'],
): KnowledgeCategory {
  return {
    id: wire.id,
    name: wire.name,
    itemCount: wire.itemCount,
    createdAt: wire.createdAt,
    updatedAt: wire.updatedAt,
  };
}

export function reindexResponseFromWire(wire: Schemas['ReindexResponse']): ReindexResponse {
  return { id: wire.id, indexStatus: indexStatusFromWire(wire.indexStatus) };
}
