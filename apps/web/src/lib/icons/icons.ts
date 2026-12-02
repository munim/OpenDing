export const ICON_NAMES = [
  'inbox',
  'star',
  'calendar',
  'layers',
  'archive-box',
  'check-circle',
  'trash',
  'moon',
  'flag',
  'folder',
  'tag',
  'clock',
  'repeat',
  'checklist',
  'notes',
  'paperclip',
  'search',
  'sliders',
  'sun',
  'moon-theme',
  'more-dots',
  'plus',
  'undo',
  'sidebar',
  'bolt',
  'menu',
  'help',
  'share',
  'user',
  'x',
] as const;

export type IconName = (typeof ICON_NAMES)[number];

export type SvgPrimitive =
  | {
      tag: 'path';
      d: string;
      fill?: 'none' | 'currentColor';
      fillOpacity?: number;
      stroke?: 'currentColor' | 'none';
    }
  | {
      tag: 'rect';
      x: number;
      y: number;
      width: number;
      height: number;
      rx?: number;
      fill?: 'none' | 'currentColor';
      fillOpacity?: number;
      stroke?: 'currentColor' | 'none';
    }
  | {
      tag: 'circle';
      cx: number;
      cy: number;
      r: number;
      fill?: 'none' | 'currentColor';
      fillOpacity?: number;
      stroke?: 'currentColor' | 'none';
    };

export const ICON_PRIMITIVES: Record<IconName, readonly SvgPrimitive[]> = {
  inbox: [
    { tag: 'rect', x: 2.8, y: 3.8, width: 14.4, height: 12.4, rx: 2.6 },
    { tag: 'path', d: 'M3 11.4h3.9l1.3 2h3.6l1.3-2H17' },
  ],
  star: [
    {
      tag: 'path',
      d: 'm10 2.4 2.3 4.65 5.15.75-3.72 3.63.88 5.12L10 14.13l-4.61 2.42.88-5.12L2.55 7.8l5.15-.75Z',
    },
  ],
  calendar: [
    { tag: 'rect', x: 3, y: 4.2, width: 14, height: 12.6, rx: 2.4 },
    { tag: 'path', d: 'M3 8.1h14M6.6 2.6v3M13.4 2.6v3' },
  ],
  layers: [
    { tag: 'path', d: 'm2.6 7 7.4-3.5L17.4 7 10 10.5 2.6 7Z' },
    { tag: 'path', d: 'M2.6 10.8 10 14.3l7.4-3.5M2.6 14.4 10 17.9l7.4-3.5' },
  ],
  'archive-box': [
    { tag: 'rect', x: 2.8, y: 3.8, width: 14.4, height: 3.4, rx: 1.1 },
    { tag: 'path', d: 'M4.2 7.2v8.2a1.6 1.6 0 0 0 1.6 1.6h8.4a1.6 1.6 0 0 0 1.6-1.6V7.2' },
    { tag: 'path', d: 'M8 11.2h4' },
  ],
  'check-circle': [
    { tag: 'circle', cx: 10, cy: 10, r: 7 },
    { tag: 'path', d: 'm6.8 10.2 2.2 2.2 4.3-4.6' },
  ],
  trash: [
    { tag: 'path', d: 'M3.6 5.6h12.8M7.6 5.6V3.6h4.8v2' },
    { tag: 'path', d: 'M5.6 5.6l.8 11.2h7.2l.8-11.2M8.4 8.6v5.2m3.2-5.2v5.2' },
  ],
  moon: [
    {
      tag: 'path',
      d: 'M15.4 11.8A5.8 5.8 0 0 1 8.2 4.6a6.2 6.2 0 1 0 7.2 7.2Z',
    },
  ],
  flag: [
    { tag: 'path', d: 'M4.8 3.2v13.6' },
    { tag: 'path', d: 'M4.8 4.2h9.8l-2 3.3 2 3.3H4.8' },
  ],
  folder: [
    {
      tag: 'path',
      d: 'M3 6a1.7 1.7 0 0 1 1.7-1.7h3.3l1.6 1.8h5.7A1.7 1.7 0 0 1 17 7.8v6.5a1.7 1.7 0 0 1-1.7 1.7H4.7A1.7 1.7 0 0 1 3 14.3V6Z',
    },
  ],
  tag: [
    { tag: 'path', d: 'M7.6 3.6 5.8 16.4M14.2 3.6l-1.8 12.8M3.6 7.5h13M3 12.5h13' },
  ],
  clock: [
    { tag: 'circle', cx: 10, cy: 10, r: 7 },
    { tag: 'path', d: 'M10 6.2V10l2.8 1.8' },
  ],
  repeat: [
    { tag: 'path', d: 'M14.8 3.4 17 5.6l-2.2 2.2' },
    { tag: 'path', d: 'M3.5 9.2V8a2.4 2.4 0 0 1 2.4-2.4H17' },
    { tag: 'path', d: 'M5.2 16.6 3 14.4l2.2-2.2' },
    { tag: 'path', d: 'M16.5 10.8V12a2.4 2.4 0 0 1-2.4 2.4H3' },
  ],
  checklist: [
    { tag: 'path', d: 'M9 5.5h8M9 10h8M9 14.5h8' },
    { tag: 'path', d: 'm3.2 5.4 1.3 1.3 2.3-2.5M3.2 10l1.3 1.3 2.3-2.5M3.2 14.5l1.3 1.3 2.3-2.5' },
  ],
  notes: [
    { tag: 'path', d: 'M3.5 5.2h13M3.5 8.8h13M3.5 12.4h9.5M3.5 16h6' },
  ],
  paperclip: [
    {
      tag: 'path',
      d: 'm14.8 9.2-5.7 5.7a3.2 3.2 0 1 1-4.5-4.5l6.4-6.4a2.1 2.1 0 1 1 3 3l-6.1 6.1a1 1 0 1 1-1.4-1.4l5.2-5.2',
    },
  ],
  search: [
    { tag: 'circle', cx: 9, cy: 9, r: 5.6 },
    { tag: 'path', d: 'm13.4 13.4 3.6 3.6' },
  ],
  sliders: [
    { tag: 'path', d: 'M3 5.5h14M3 10h14M3 14.5h14' },
    { tag: 'circle', cx: 7, cy: 5.5, r: 1.7, fill: 'currentColor', fillOpacity: 0.16 },
    { tag: 'circle', cx: 13, cy: 10, r: 1.7, fill: 'currentColor', fillOpacity: 0.16 },
    { tag: 'circle', cx: 8.2, cy: 14.5, r: 1.7, fill: 'currentColor', fillOpacity: 0.16 },
  ],
  sun: [
    { tag: 'circle', cx: 10, cy: 10, r: 3.6 },
    {
      tag: 'path',
      d: 'M10 2.4v1.8M10 15.8v1.8M2.4 10h1.8M15.8 10h1.8M4.6 4.6l1.3 1.3M14.1 14.1l1.3 1.3M15.4 4.6l-1.3 1.3M5.9 14.1l-1.3 1.3',
    },
  ],
  'moon-theme': [
    {
      tag: 'path',
      d: 'M14.6 12.4A5.4 5.4 0 0 1 7.6 5.4a5.8 5.8 0 1 0 7 7Z',
    },
    { tag: 'path', d: 'M14.5 3.4v2.6M13.2 4.7h2.6' },
  ],
  'more-dots': [
    { tag: 'circle', cx: 4.6, cy: 10, r: 1.4, fill: 'currentColor', stroke: 'none' },
    { tag: 'circle', cx: 10, cy: 10, r: 1.4, fill: 'currentColor', stroke: 'none' },
    { tag: 'circle', cx: 15.4, cy: 10, r: 1.4, fill: 'currentColor', stroke: 'none' },
  ],
  plus: [{ tag: 'path', d: 'M10 4.2v11.6M4.2 10h11.6' }],
  undo: [
    { tag: 'path', d: 'M5.8 7.5h6a4.1 4.1 0 0 1 0 8.2H8.8' },
    { tag: 'path', d: 'M8.2 4.8 5.2 7.5l3 2.7' },
  ],
  sidebar: [
    { tag: 'rect', x: 2.8, y: 3.8, width: 14.4, height: 12.4, rx: 2.2 },
    { tag: 'path', d: 'M7.6 3.8v12.4' },
  ],
  bolt: [{ tag: 'path', d: 'M11.3 2.6 4.8 11h5l-1.1 6.4 6.5-8.4h-5l1.1-6.4Z' }],
  menu: [{ tag: 'path', d: 'M3.5 5.5h13M3.5 10h13M3.5 14.5h13' }],
  help: [
    { tag: 'circle', cx: 10, cy: 10, r: 7 },
    { tag: 'path', d: 'M8 8a2.1 2.1 0 0 1 4 .75c0 1.35-2 1.65-2 2.95' },
    { tag: 'circle', cx: 10, cy: 14.3, r: 0.7, fill: 'currentColor', stroke: 'none' },
  ],
  share: [
    { tag: 'path', d: 'M10 3.2v9.2M6.8 6.4 10 3.2l3.2 3.2' },
    { tag: 'path', d: 'M4.4 10.6v4.6a1.6 1.6 0 0 0 1.6 1.6h8a1.6 1.6 0 0 0 1.6-1.6v-4.6' },
  ],
  user: [
    { tag: 'circle', cx: 10, cy: 7.2, r: 3.2 },
    { tag: 'path', d: 'M4.2 16.8a5.8 5.8 0 0 1 11.6 0' },
  ],
  x: [{ tag: 'path', d: 'M5.2 5.2 14.8 14.8M14.8 5.2 5.2 14.8' }],
};
