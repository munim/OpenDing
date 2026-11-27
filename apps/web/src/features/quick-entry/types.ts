import type { EngineClient, PlanningBucket, ViewSnapshot } from '../../lib/engine/client';

export type QuickEntryMode = 'modal' | 'standalone-hud' | 'mobile-sheet';

export type QuickEntryDefaultDest =
  | 'inbox'
  | { projectId: string; headingId?: string }
  | { areaId: string };

export interface QuickEntryInitialContext {
  title?: string;
  notes?: string;
  sourceUrl?: string;
  defaultDest?: QuickEntryDefaultDest;
}

export interface QuickEntryHeadingOption {
  id: string;
  project_id: string;
  title: string;
  archived_at?: number | null;
}

export interface QuickEntryTagOption {
  id: string;
  name: string;
  parent_id?: string | null;
}

export interface QuickEntryChecklistStep {
  id: string;
  text: string;
  done: boolean;
}

export interface QuickEntryWhen {
  planning: PlanningBucket;
  evening_intent: boolean;
}

export interface QuickEntryDraft {
  title: string;
  notes: string;
  dest: QuickEntryDefaultDest;
  when: QuickEntryWhen | null;
  deadline: string | null;
  tags: string[];
  effortMinutes: number | null;
  sourceUrl: string | null;
  checklist: QuickEntryChecklistStep[];
}

export type QuickEntryPickerKind =
  | null
  | 'dest'
  | 'when'
  | 'deadline'
  | 'tags'
  | 'effort'
  | 'link';

export interface ProjectMatchRef {
  id: string;
  title: string;
}

export interface AreaMatchRef {
  id: string;
  name: string;
}

export type AbsorbedTokenPayload =
  | { kind: 'tag'; name: string }
  | { kind: 'effort'; minutes: number }
  | { kind: 'project'; projectId: string; title: string }
  | { kind: 'area'; areaId: string; name: string }
  | { kind: 'deadline'; date: string }
  | { kind: 'when'; when: QuickEntryWhen };

export interface ExtractedCaptureToken {
  start: number;
  end: number;
  raw: string;
  payload: AbsorbedTokenPayload;
}

export interface CaptureAbsorptionResult {
  cleanTitle: string;
  extractedTokens: ExtractedCaptureToken[];
  tags: string[];
  effortMinutes: number | null;
  dest: QuickEntryDefaultDest | null;
  deadline: string | null;
  when: QuickEntryWhen | null;
}

export interface QuickEntryProps {
  mode?: QuickEntryMode;
  engine: EngineClient;
  snapshot: ViewSnapshot;
  todayIso: string;
  headings?: QuickEntryHeadingOption[];
  tags?: QuickEntryTagOption[];
  initialContext?: QuickEntryInitialContext;
  onClose: () => void;
  onCommitted?: (count: number) => void;
}
