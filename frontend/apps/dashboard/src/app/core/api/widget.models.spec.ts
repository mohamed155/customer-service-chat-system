import type { components } from './generated/api';
import { updateWidgetPayload, widgetInstanceFromWire } from './widget.models';

type Schemas = components['schemas'];

const WIDGET: Schemas['WidgetInstanceDto'] = {
  id: 'wgt-1',
  publicId: 'pub-1',
  name: 'Support',
  displayName: 'Support Chat',
  enabled: true,
  allowedDomains: ['example.com'],
  createdAt: '2026-07-01T00:00:00Z',
  updatedAt: '2026-07-10T00:00:00Z',
};

describe('widget models', () => {
  it('keeps null and omitted optional settings nullable', () => {
    expect(
      widgetInstanceFromWire({
        ...WIDGET,
        primaryColor: null,
        welcomeMessage: null,
        position: null,
        theme: null,
      }),
    ).toMatchObject({
      primaryColor: null,
      welcomeMessage: null,
      position: null,
      theme: null,
    });

    expect(widgetInstanceFromWire(WIDGET)).toMatchObject({
      primaryColor: null,
      welcomeMessage: null,
      position: null,
      theme: null,
    });
  });

  it('maps unknown position and theme values to null', () => {
    expect(
      widgetInstanceFromWire({ ...WIDGET, position: 'center', theme: 'system' }),
    ).toMatchObject({ position: null, theme: null });
  });

  it('fills required update fields from the selected instance before applying the form', () => {
    const selected = widgetInstanceFromWire({
      ...WIDGET,
      primaryColor: '#0066FF',
      welcomeMessage: 'Hello',
      position: 'bottom-right',
      theme: 'light',
    });

    expect(updateWidgetPayload(selected, { displayName: 'Updated' })).toEqual({
      name: 'Support',
      displayName: 'Updated',
      enabled: true,
      allowedDomains: ['example.com'],
      primaryColor: '#0066FF',
      welcomeMessage: 'Hello',
      position: 'bottom-right',
      theme: 'light',
    });
  });
});
