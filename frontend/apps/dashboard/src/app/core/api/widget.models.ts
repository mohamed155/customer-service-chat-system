import type { components } from './generated/api';

type Schemas = components['schemas'];

export type WidgetPosition = 'bottom-right' | 'bottom-left';
export type WidgetTheme = 'light' | 'dark';

/** Dashboard model. Nullable settings stay nullable so a PUT never invents stored values. */
export interface WidgetInstance {
  id: string;
  publicId: string;
  name: string;
  displayName: string;
  primaryColor: string | null;
  welcomeMessage: string | null;
  position: WidgetPosition | null;
  theme: WidgetTheme | null;
  enabled: boolean;
  allowedDomains: string[];
  createdAt: string;
  updatedAt: string;
}

export function widgetInstanceFromWire(wire: Schemas['WidgetInstanceDto']): WidgetInstance {
  return {
    id: wire.id,
    publicId: wire.publicId,
    name: wire.name,
    displayName: wire.displayName,
    primaryColor: wire.primaryColor ?? null,
    welcomeMessage: wire.welcomeMessage ?? null,
    position: widgetPositionFromWire(wire.position),
    theme: widgetThemeFromWire(wire.theme),
    enabled: wire.enabled,
    allowedDomains: wire.allowedDomains,
    createdAt: wire.createdAt,
    updatedAt: wire.updatedAt,
  };
}

function widgetPositionFromWire(value: string | null | undefined): WidgetPosition | null {
  if (value === 'bottom-right' || value === 'bottom-left') return value;
  return null;
}

function widgetThemeFromWire(value: string | null | undefined): WidgetTheme | null {
  if (value === 'light' || value === 'dark') return value;
  return null;
}

export function updateWidgetPayload(
  instance: WidgetInstance,
  form: Partial<WidgetInstance>,
): Schemas['UpdateWidgetInstancePayload'] {
  const merged = { ...instance, ...form };
  return {
    name: merged.name,
    displayName: merged.displayName,
    enabled: merged.enabled,
    allowedDomains: merged.allowedDomains,
    primaryColor: merged.primaryColor,
    welcomeMessage: merged.welcomeMessage,
    position: merged.position,
    theme: merged.theme,
  };
}
