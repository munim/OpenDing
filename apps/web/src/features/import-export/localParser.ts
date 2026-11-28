import {
  createEmptySnapshot,
  localTodayIso,
  type Area,
  type EngineClient,
  type PlanningBucket,
  type Project,
  type Snapshot,
  type Task,
  type TaskParent,
  type UserTaskPlan,
} from '../../lib/engine/client';
import { validateBackupJson } from '../preferences/backupValidation';
import type { ImportFormat, ImportMode, ImportPreview } from './types';

export interface LocalParsedImport {
  preview: ImportPreview;
  snapshot: Snapshot;
}

function isPlainObject(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function newId(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return crypto.randomUUID();
  }
  const rand = () => Math.floor(Math.random() * 0xffffffff).toString(16).padStart(8, '0');
  return `${rand()}-${rand().slice(0, 4)}-4${rand().slice(0, 3)}-a${rand().slice(0, 3)}-${rand()}${rand().slice(0, 4)}`;
}

/**
 * Auto-detects the import format from filename extension and content structure.
 */
export function detectImportFormat(filename: string | null | undefined, content: string): ImportFormat {
  const ext = filename?.split('.').pop()?.toLowerCase();
  const trimmed = content.replace(/^\uFEFF/, '').trimStart();

  if (ext === 'csv') return 'todoist_csv';
  if (ext === 'md' || ext === 'markdown' || ext === 'txt') return 'markdown';

  if (trimmed.startsWith('{') || trimmed.startsWith('[')) {
    try {
      const parsed: unknown = JSON.parse(trimmed);
      if (isPlainObject(parsed)) {
        if (
          parsed.format === 'opending-backup-v1' ||
          parsed.format === 'opending-backup' ||
          ('user_task_plans' in parsed && 'tasks' in parsed)
        ) {
          return 'opending_json';
        }
        if ('tm_tasks' in parsed || 'TMTask' in parsed || 'tm_areas' in parsed || 'TMArea' in parsed) {
          return 'things3_json';
        }
        if ('items' in parsed || 'sections' in parsed || 'labels' in parsed) {
          return 'todoist_json';
        }
        if ('areas' in parsed) {
          return 'things3_json';
        }
        if ('projects' in parsed || 'tasks' in parsed) {
          return 'todoist_json';
        }
      } else if (Array.isArray(parsed) && parsed.length > 0 && isPlainObject(parsed[0])) {
        if ('attributes' in parsed[0] && 'type' in parsed[0]) {
          return 'things3_json';
        }
        if ('content' in parsed[0] || 'project_id' in parsed[0]) {
          return 'todoist_json';
        }
      }
    } catch {
      return 'opending_json';
    }
    return 'opending_json';
  }

  const firstLine = trimmed.split(/\r?\n/, 1)[0] ?? '';
  if (firstLine.toUpperCase().startsWith('TYPE,CONTENT')) {
    return 'todoist_csv';
  }

  return 'markdown';
}

function parseIsoDate(raw: unknown): string | null {
  if (typeof raw !== 'string') return null;
  const trimmed = raw.trim();
  if (/^\d{4}-\d{2}-\d{2}/.test(trimmed)) {
    return trimmed.slice(0, 10);
  }
  return null;
}

function parseThingsDate(raw: unknown): string | null {
  if (typeof raw === 'string') return parseIsoDate(raw);
  if (typeof raw === 'number' && Number.isFinite(raw) && raw !== 0) {
    const intVal = Math.trunc(raw);
    if (intVal > 0 && (intVal & 0x7f) === 0) {
      const year = (intVal >> 16) & 0x7ff;
      const month = (intVal >> 12) & 0xf;
      const day = (intVal >> 7) & 0x1f;
      if (year >= 1970 && year <= 2200 && month >= 1 && month <= 12 && day >= 1 && day <= 31) {
        return `${String(year).padStart(4, '0')}-${String(month).padStart(2, '0')}-${String(day).padStart(2, '0')}`;
      }
    }
    const unixSecs =
      Math.abs(intVal) >= 1_000_000_000_000
        ? Math.floor(intVal / 1000)
        : intVal >= 1_262_304_000
          ? intVal
          : intVal + 978_307_200;
    const d = new Date(unixSecs * 1000);
    if (!Number.isNaN(d.getTime())) {
      return d.toISOString().slice(0, 10);
    }
  }
  return null;
}

function parseRfc4180Csv(input: string): string[][] {
  const text = input.replace(/^\uFEFF/, '');
  if (!text.trim()) {
    throw new Error('Import payload is empty.');
  }
  const rows: string[][] = [];
  let row: string[] = [];
  let field = '';
  let inQuotes = false;
  let fieldStarted = false;

  for (let i = 0; i < text.length; i += 1) {
    const ch = text[i]!;
    if (inQuotes) {
      if (ch === '"') {
        if (text[i + 1] === '"') {
          field += '"';
          i += 1;
        } else {
          inQuotes = false;
        }
      } else {
        field += ch;
      }
      continue;
    }

    if (ch === '"' && !fieldStarted && field.length === 0) {
      inQuotes = true;
      fieldStarted = true;
    } else if (ch === ',') {
      row.push(field);
      field = '';
      fieldStarted = false;
    } else if (ch === '\r') {
      if (text[i + 1] === '\n') i += 1;
      row.push(field);
      rows.push(row);
      row = [];
      field = '';
      fieldStarted = false;
    } else if (ch === '\n') {
      row.push(field);
      rows.push(row);
      row = [];
      field = '';
      fieldStarted = false;
    } else {
      field += ch;
      fieldStarted = true;
    }
  }

  if (inQuotes) {
    throw new Error('Unterminated quoted field in CSV payload.');
  }
  if (fieldStarted || row.length > 0 || field.length > 0) {
    row.push(field);
    rows.push(row);
  }
  return rows;
}

function parseOpendingJsonLocal(content: string): LocalParsedImport {
  let parsed: unknown;
  try {
    parsed = JSON.parse(content);
  } catch (err) {
    throw new Error(`Invalid JSON syntax: ${err instanceof Error ? err.message : String(err)}`);
  }

  if (!isPlainObject(parsed)) {
    throw new Error('Backup root must be a JSON object.');
  }

  // Support canonical `opending-backup-v1` as well as legacy `opending-backup` / bare Snapshot.
  if (parsed.format === 'opending-backup-v1') {
    if (parsed.schema_version !== 1) {
      throw new Error(`Unsupported schema_version "${String(parsed.schema_version)}" (expected 1).`);
    }
    const normalizedObj: Record<string, unknown> = {
      tasks: parsed.tasks ?? [],
      user_task_plans: parsed.user_task_plans ?? [],
      projects: parsed.projects ?? [],
      areas: parsed.areas ?? [],
      headings: parsed.headings ?? [],
      checklist_items: parsed.checklist_items ?? [],
      tags: parsed.tags ?? [],
      reminders: parsed.reminders ?? [],
      repeat_templates: parsed.repeat_templates ?? [],
      order_entries: parsed.order_entries ?? [],
      external_refs: parsed.external_refs ?? [],
      share_grants: [],
    };
    const validated = validateBackupJson(JSON.stringify(normalizedObj));
    if (!validated.ok) {
      throw new Error(validated.error);
    }
    return {
      snapshot: validated.snapshot,
      preview: {
        areas: validated.counts.areas,
        projects: validated.counts.projects,
        headings: validated.counts.headings,
        tasks: validated.counts.tasks,
        checklist_items: validated.counts.checklistItems,
        tags: validated.counts.tags,
        reminders: validated.snapshot.reminders.length,
        repeat_templates: validated.snapshot.repeat_templates.length,
        skipped: 0,
        warnings: [],
      },
    };
  }

  const validated = validateBackupJson(content);
  if (!validated.ok) {
    throw new Error(validated.error);
  }
  return {
    snapshot: validated.snapshot,
    preview: {
      areas: validated.counts.areas,
      projects: validated.counts.projects,
      headings: validated.counts.headings,
      tasks: validated.counts.tasks,
      checklist_items: validated.counts.checklistItems,
      tags: validated.counts.tags,
      reminders: validated.snapshot.reminders.length,
      repeat_templates: validated.snapshot.repeat_templates.length,
      skipped: 0,
      warnings: [],
    },
  };
}

function parseThings3JsonLocal(
  content: string,
  userId: string,
  todayIso: string,
): LocalParsedImport {
  let parsed: unknown;
  try {
    parsed = JSON.parse(content);
  } catch (err) {
    throw new Error(`Invalid Things 3 JSON: ${err instanceof Error ? err.message : String(err)}`);
  }

  const now = Date.now();
  const snapshot = createEmptySnapshot();
  const warnings: string[] = [];
  let skipped = 0;

  if (isPlainObject(parsed) && ('tm_tasks' in parsed || 'TMTask' in parsed || 'tm_areas' in parsed)) {
    const rawAreas = (parsed.tm_areas ?? parsed.TMArea ?? []) as Array<Record<string, unknown>>;
    const rawTags = (parsed.tm_tags ?? parsed.TMTag ?? []) as Array<Record<string, unknown>>;
    const rawTasks = (parsed.tm_tasks ?? parsed.TMTask ?? []) as Array<Record<string, unknown>>;
    const rawChecklist = (parsed.tm_checklist_items ?? parsed.TMChecklistItem ?? []) as Array<
      Record<string, unknown>
    >;
    const rawTaskTags = (parsed.tm_task_tags ?? parsed.TMTaskTag ?? []) as Array<
      Record<string, unknown>
    >;

    const areaMap = new Map<string, string>();
    const tagMap = new Map<string, string>();
    const projMap = new Map<string, string>();
    const headMap = new Map<string, { id: string; projectId: string }>();
    const taskMap = new Map<string, string>();

    for (const tag of rawTags) {
      const title = String(tag.title ?? '').trim();
      const uuid = String(tag.uuid ?? '');
      if (!title || !uuid) {
        skipped += 1;
        continue;
      }
      tagMap.set(uuid, newId());
    }
    for (const tag of rawTags) {
      const uuid = String(tag.uuid ?? '');
      const id = tagMap.get(uuid);
      if (!id) continue;
      const parentUuid = typeof tag.parent === 'string' ? tag.parent : null;
      snapshot.tags.push({
        id,
        name: String(tag.title ?? '').trim(),
        parent_id: parentUuid ? (tagMap.get(parentUuid) ?? null) : null,
        shortcut_slot: null,
        created_at: now,
        updated_at: now,
      });
    }

    const tagsByTaskUuid = new Map<string, string[]>();
    for (const rel of rawTaskTags) {
      const tKey = String(rel.tasks ?? rel.task ?? '');
      const tagKey = String(rel.tags ?? rel.tag ?? '');
      const mappedTag = tagMap.get(tagKey);
      if (tKey && mappedTag) {
        const list = tagsByTaskUuid.get(tKey) ?? [];
        list.push(mappedTag);
        tagsByTaskUuid.set(tKey, list);
      }
    }

    for (const area of rawAreas) {
      const title = String(area.title ?? '').trim();
      const uuid = String(area.uuid ?? '');
      if (!title || !uuid || area.visible === 0) {
        skipped += 1;
        continue;
      }
      const id = newId();
      areaMap.set(uuid, id);
      snapshot.areas.push({
        id,
        name: title,
        tag_ids: [],
        created_by: userId,
        updated_by: userId,
        created_at: now,
        updated_at: now,
      });
    }

    // Projects (type = 1)
    for (const row of rawTasks) {
      if (Number(row.trashed ?? 0) !== 0) {
        skipped += 1;
        continue;
      }
      if (Number(row.type ?? 0) !== 1) continue;
      const title = String(row.title ?? '').trim();
      const uuid = String(row.uuid ?? '');
      if (!title || !uuid) {
        skipped += 1;
        continue;
      }
      const id = newId();
      projMap.set(uuid, id);
      const startDate = parseThingsDate(row.startDate ?? row.start_date);
      const planning: PlanningBucket = startDate
        ? { scheduled: startDate }
        : Number(row.start ?? 1) === 2
          ? 'someday'
          : 'active';
      const status = Number(row.status ?? 0);
      snapshot.projects.push({
        id,
        title,
        notes: String(row.notes ?? ''),
        area_id: typeof row.area === 'string' ? (areaMap.get(row.area) ?? null) : null,
        planning,
        deadline: parseThingsDate(row.deadline ?? row.dueDate),
        evening_intent: Number(row.startBucket ?? 0) === 1 && typeof planning === 'object',
        lifecycle:
          status === 3
            ? { status: 'completed', at: now }
            : status === 2
              ? { status: 'canceled', at: now }
              : { status: 'open' },
        logged_at: status === 3 || status === 2 ? now : null,
        trashed_at: null,
        tag_ids: tagsByTaskUuid.get(uuid) ?? [],
        created_by: userId,
        updated_by: userId,
        created_at: now,
        updated_at: now,
      });
    }

    // Headings (type = 2)
    for (const row of rawTasks) {
      if (Number(row.trashed ?? 0) !== 0 || Number(row.type ?? 0) !== 2) continue;
      const title = String(row.title ?? '').trim();
      const uuid = String(row.uuid ?? '');
      const projectId = typeof row.project === 'string' ? projMap.get(row.project) : undefined;
      if (!title || !uuid || !projectId) {
        skipped += 1;
        warnings.push(`Skipped Things 3 heading "${title || uuid}" with missing parent project.`);
        continue;
      }
      const id = newId();
      headMap.set(uuid, { id, projectId });
      snapshot.headings.push({
        id,
        project_id: projectId,
        title,
        archived_at: null,
        created_at: now,
        updated_at: now,
      });
    }

    // Tasks (type = 0)
    for (const row of rawTasks) {
      if (Number(row.trashed ?? 0) !== 0 || Number(row.type ?? 0) !== 0) continue;
      const title = String(row.title ?? '').trim();
      const uuid = String(row.uuid ?? '');
      if (!title || !uuid) {
        skipped += 1;
        continue;
      }
      const id = newId();
      taskMap.set(uuid, id);

      let parent: TaskParent | null = null;
      const headingInfo = typeof row.heading === 'string' ? headMap.get(row.heading) : undefined;
      if (headingInfo) {
        parent = { project: { project_id: headingInfo.projectId, heading_id: headingInfo.id } };
      } else if (typeof row.project === 'string' && projMap.has(row.project)) {
        parent = { project: { project_id: projMap.get(row.project)!, heading_id: null } };
      } else if (typeof row.area === 'string' && areaMap.has(row.area)) {
        parent = { area: areaMap.get(row.area)! };
      }

      const startDate = parseThingsDate(row.startDate ?? row.start_date);
      const evening = Number(row.startBucket ?? 0) === 1;
      const planning: PlanningBucket = startDate
        ? { scheduled: startDate }
        : evening
          ? { scheduled: todayIso }
          : Number(row.start ?? 0) === 2
            ? 'someday'
            : 'active';
      const status = Number(row.status ?? 0);

      snapshot.tasks.push({
        id,
        title,
        notes: String(row.notes ?? ''),
        processing:
          Number(row.start ?? 0) === 0 && parent === null && planning === 'active' && status === 0
            ? 'inbox'
            : 'processed',
        parent,
        deadline: parseThingsDate(row.deadline ?? row.dueDate),
        effort_minutes: null,
        lifecycle:
          status === 3
            ? { status: 'completed', at: now }
            : status === 2
              ? { status: 'canceled', at: now }
              : { status: 'open' },
        logged_at: status === 3 || status === 2 ? now : null,
        trashed_at: null,
        assignee_id: null,
        created_by: userId,
        updated_by: userId,
        completed_by: status === 3 ? userId : null,
        repeat_occurrence: null,
        source_url: null,
        tag_ids: tagsByTaskUuid.get(uuid) ?? [],
        created_at: now,
        updated_at: now,
      });

      if (planning !== 'active' || evening) {
        snapshot.user_task_plans.push({
          user_id: userId,
          task_id: id,
          planning,
          evening_intent: evening && typeof planning === 'object',
          today_order: null,
          updated_at: now,
        });
      }
    }

    for (const item of rawChecklist) {
      const text = String(item.title ?? '').trim();
      const taskId = typeof item.task === 'string' ? taskMap.get(item.task) : undefined;
      if (!text || !taskId) {
        skipped += 1;
        continue;
      }
      snapshot.checklist_items.push({
        id: newId(),
        task_id: taskId,
        text,
        completed: Number(item.status ?? 0) === 3,
        created_at: now,
        updated_at: now,
      });
    }
  } else if (isPlainObject(parsed) && ('areas' in parsed || 'projects' in parsed || 'tasks' in parsed)) {
    const rawAreas = (Array.isArray(parsed.areas) ? parsed.areas : []) as Array<Record<string, unknown>>;
    const rawProjects = (Array.isArray(parsed.projects) ? parsed.projects : []) as Array<Record<string, unknown>>;
    const rawTasks = (Array.isArray(parsed.tasks) ? parsed.tasks : []) as Array<Record<string, unknown>>;

    const areaByName = new Map<string, string>();
    for (const a of rawAreas) {
      const name = String(a.title ?? a.name ?? '').trim();
      if (!name) continue;
      const id = newId();
      areaByName.set(name.toLowerCase(), id);
      snapshot.areas.push({
        id,
        name,
        tag_ids: [],
        created_by: userId,
        updated_by: userId,
        created_at: now,
        updated_at: now,
      });
    }

    const pushTask = (t: Record<string, unknown>, parent: TaskParent | null) => {
      const title = String(t.title ?? '').trim();
      if (!title) {
        skipped += 1;
        return;
      }
      const id = newId();
      snapshot.tasks.push({
        id,
        title,
        notes: String(t.notes ?? ''),
        processing: parent ? 'processed' : 'inbox',
        parent,
        deadline: parseThingsDate(t.deadline),
        effort_minutes: null,
        lifecycle: t.completed ? { status: 'completed', at: now } : { status: 'open' },
        logged_at: t.completed ? now : null,
        trashed_at: null,
        assignee_id: null,
        created_by: userId,
        updated_by: userId,
        completed_by: t.completed ? userId : null,
        repeat_occurrence: null,
        source_url: null,
        tag_ids: [],
        created_at: now,
        updated_at: now,
      });
      const checklist = (t.checklist ?? t.checklist_items ?? t['checklist-items'] ?? []) as unknown[];
      for (const item of checklist) {
        const text = typeof item === 'string' ? item.trim() : isPlainObject(item) ? String(item.title ?? item.text ?? '').trim() : '';
        if (!text) continue;
        snapshot.checklist_items.push({
          id: newId(),
          task_id: id,
          text,
          completed: isPlainObject(item) ? Boolean(item.completed) : false,
          created_at: now,
          updated_at: now,
        });
      }
    };

    for (const p of rawProjects) {
      const title = String(p.title ?? '').trim();
      if (!title) continue;
      const pid = newId();
      const areaName = typeof p.area === 'string' ? p.area.toLowerCase() : '';
      snapshot.projects.push({
        id: pid,
        title,
        notes: String(p.notes ?? ''),
        area_id: areaByName.get(areaName) ?? null,
        planning: 'active',
        deadline: parseThingsDate(p.deadline),
        evening_intent: false,
        lifecycle: p.completed ? { status: 'completed', at: now } : { status: 'open' },
        logged_at: p.completed ? now : null,
        trashed_at: null,
        tag_ids: [],
        created_by: userId,
        updated_by: userId,
        created_at: now,
        updated_at: now,
      });
      const pTasks = (Array.isArray(p.tasks) ? p.tasks : Array.isArray(p.items) ? p.items : []) as Array<
        Record<string, unknown>
      >;
      for (const t of pTasks) {
        pushTask(t, { project: { project_id: pid, heading_id: null } });
      }
    }

    for (const t of rawTasks) {
      pushTask(t, null);
    }
  } else {
    throw new Error('JSON payload does not match Things 3 export format.');
  }

  return {
    snapshot,
    preview: {
      areas: snapshot.areas.length,
      projects: snapshot.projects.length,
      headings: snapshot.headings.length,
      tasks: snapshot.tasks.length,
      checklist_items: snapshot.checklist_items.length,
      tags: snapshot.tags.length,
      skipped,
      warnings,
    },
  };
}

function parseTodoistCsvLocal(content: string, userId: string): LocalParsedImport {
  const rows = parseRfc4180Csv(content);
  if (rows.length === 0) throw new Error('CSV payload is empty.');
  const header = rows[0]!.map((c) => c.trim().toUpperCase());
  const typeIdx = header.indexOf('TYPE');
  const contentIdx = header.indexOf('CONTENT');
  if (typeIdx === -1 || contentIdx === -1) {
    throw new Error('Todoist CSV header must include TYPE and CONTENT columns.');
  }
  const descIdx = header.indexOf('DESCRIPTION');
  const indentIdx = header.indexOf('INDENT');
  const dateIdx = header.indexOf('DATE');
  const priorityIdx = header.indexOf('PRIORITY');

  const now = Date.now();
  const snapshot = createEmptySnapshot();
  const warnings: string[] = [];
  let skipped = 0;

  const tagByName = new Map<string, string>();
  const ensureTag = (name: string): string => {
    const clean = name.trim().replace(/^[@#]/, '');
    const key = clean.toLowerCase();
    const existing = tagByName.get(key);
    if (existing) return existing;
    const id = newId();
    tagByName.set(key, id);
    snapshot.tags.push({ id, name: clean, parent_id: null, shortcut_slot: null, created_at: now, updated_at: now });
    return id;
  };

  let currentProjectId: string | null = null;
  let currentHeadingId: string | null = null;
  let lastTask: Task | null = null;

  for (let r = 1; r < rows.length; r += 1) {
    const row = rows[r]!;
    if (row.every((c) => c.trim() === '')) continue;
    const rowType = (row[typeIdx] ?? '').trim().toLowerCase();
    const rawContent = (row[contentIdx] ?? '').trim();

    if (rowType === 'section') {
      if (!rawContent) {
        skipped += 1;
        continue;
      }
      if (!currentProjectId) {
        currentProjectId = newId();
        snapshot.projects.push({
          id: currentProjectId,
          title: 'Todoist Import',
          notes: '',
          area_id: null,
          planning: 'active',
          deadline: null,
          evening_intent: false,
          lifecycle: { status: 'open' },
          logged_at: null,
          trashed_at: null,
          tag_ids: [],
          created_by: userId,
          updated_by: userId,
          created_at: now,
          updated_at: now,
        });
      }
      currentHeadingId = newId();
      snapshot.headings.push({
        id: currentHeadingId,
        project_id: currentProjectId,
        title: rawContent,
        archived_at: null,
        created_at: now,
        updated_at: now,
      });
    } else if (rowType === 'task') {
      if (!rawContent) {
        skipped += 1;
        continue;
      }
      const indent = Number.parseInt((indentIdx >= 0 ? row[indentIdx] : '1') ?? '1', 10) || 1;
      if (indent >= 2 && lastTask) {
        snapshot.checklist_items.push({
          id: newId(),
          task_id: lastTask.id,
          text: rawContent,
          completed: false,
          created_at: now,
          updated_at: now,
        });
        continue;
      }

      const tagIds: string[] = [];
      const titleTokens: string[] = [];
      for (const tok of rawContent.split(/\s+/)) {
        if (tok.startsWith('@') && tok.length > 1) {
          tagIds.push(ensureTag(tok.slice(1)));
        } else {
          titleTokens.push(tok);
        }
      }
      const prio = (priorityIdx >= 0 ? row[priorityIdx] : '')?.trim();
      if (prio === '1' || prio === '2' || prio === '3') {
        tagIds.push(ensureTag(`p${prio}`));
      }

      const title = titleTokens.join(' ') || rawContent;
      const dateRaw = (dateIdx >= 0 ? row[dateIdx] : '')?.trim() ?? '';
      const scheduled = parseIsoDate(dateRaw);
      let notes = (descIdx >= 0 ? row[descIdx] : '')?.trim() ?? '';
      if (dateRaw && !scheduled) {
        warnings.push(`Row ${r + 1}: unparsed Todoist date "${dateRaw}" preserved in notes.`);
        notes = notes ? `${notes}\nTodoist date: ${dateRaw}` : `Todoist date: ${dateRaw}`;
      }

      const parent: TaskParent | null = currentProjectId
        ? { project: { project_id: currentProjectId, heading_id: currentHeadingId } }
        : null;
      const taskId = newId();
      const task: Task = {
        id: taskId,
        title,
        notes,
        processing: parent || scheduled ? 'processed' : 'inbox',
        parent,
        deadline: null,
        effort_minutes: null,
        lifecycle: { status: 'open' },
        logged_at: null,
        trashed_at: null,
        assignee_id: null,
        created_by: userId,
        updated_by: userId,
        completed_by: null,
        repeat_occurrence: null,
        source_url: null,
        tag_ids: tagIds,
        created_at: now,
        updated_at: now,
      };
      snapshot.tasks.push(task);
      lastTask = task;

      if (scheduled) {
        snapshot.user_task_plans.push({
          user_id: userId,
          task_id: taskId,
          planning: { scheduled },
          evening_intent: false,
          today_order: null,
          updated_at: now,
        });
      }
    } else if (rowType === 'note' && rawContent && lastTask) {
      lastTask.notes = lastTask.notes ? `${lastTask.notes}\n${rawContent}` : rawContent;
    } else {
      skipped += 1;
    }
  }

  return {
    snapshot,
    preview: {
      areas: 0,
      projects: snapshot.projects.length,
      headings: snapshot.headings.length,
      tasks: snapshot.tasks.length,
      checklist_items: snapshot.checklist_items.length,
      tags: snapshot.tags.length,
      skipped,
      warnings,
    },
  };
}

function parseTodoistJsonLocal(content: string, userId: string): LocalParsedImport {
  let parsed: unknown;
  try {
    parsed = JSON.parse(content);
  } catch (err) {
    throw new Error(`Invalid Todoist JSON: ${err instanceof Error ? err.message : String(err)}`);
  }

  const now = Date.now();
  const snapshot = createEmptySnapshot();
  const warnings: string[] = [];
  let skipped = 0;

  const obj: Record<string, unknown> = Array.isArray(parsed)
    ? { tasks: parsed }
    : isPlainObject(parsed)
      ? parsed
      : (() => {
          throw new Error('Todoist JSON root must be an object or array.');
        })();

  if (!('items' in obj || 'tasks' in obj || 'projects' in obj || 'sections' in obj)) {
    throw new Error('JSON object does not match Todoist export schema.');
  }

  const projMap = new Map<string, string>();
  const rawProjects = (Array.isArray(obj.projects) ? obj.projects : []) as Array<Record<string, unknown>>;
  for (const p of rawProjects) {
    const name = String(p.name ?? '').trim();
    if (!name || p.is_inbox_project || name.toLowerCase() === 'inbox') continue;
    const id = newId();
    projMap.set(String(p.id), id);
    snapshot.projects.push({
      id,
      title: name,
      notes: '',
      area_id: null,
      planning: 'active',
      deadline: null,
      evening_intent: false,
      lifecycle: { status: 'open' },
      logged_at: null,
      trashed_at: null,
      tag_ids: [],
      created_by: userId,
      updated_by: userId,
      created_at: now,
      updated_at: now,
    });
  }

  const secMap = new Map<string, { id: string; projectId: string }>();
  const rawSections = (Array.isArray(obj.sections) ? obj.sections : []) as Array<Record<string, unknown>>;
  for (const s of rawSections) {
    const name = String(s.name ?? '').trim();
    const pid = projMap.get(String(s.project_id));
    if (!name || !pid) {
      skipped += 1;
      continue;
    }
    const id = newId();
    secMap.set(String(s.id), { id, projectId: pid });
    snapshot.headings.push({ id, project_id: pid, title: name, archived_at: null, created_at: now, updated_at: now });
  }

  const allItems = [
    ...((Array.isArray(obj.items) ? obj.items : []) as Array<Record<string, unknown>>),
    ...((Array.isArray(obj.tasks) ? obj.tasks : []) as Array<Record<string, unknown>>),
  ];

  const taskMap = new Map<string, string>();
  const subtasks: Array<Record<string, unknown>> = [];
  for (const item of allItems) {
    if (item.parent_id !== undefined && item.parent_id !== null) {
      subtasks.push(item);
      continue;
    }
    const title = String(item.content ?? item.title ?? '').trim();
    if (!title) {
      skipped += 1;
      continue;
    }
    const id = newId();
    if (item.id !== undefined && item.id !== null) {
      taskMap.set(String(item.id), id);
    }
    let parent: TaskParent | null = null;
    const sec = item.section_id !== undefined && item.section_id !== null ? secMap.get(String(item.section_id)) : undefined;
    if (sec) {
      parent = { project: { project_id: sec.projectId, heading_id: sec.id } };
    } else if (item.project_id !== undefined && item.project_id !== null && projMap.has(String(item.project_id))) {
      parent = { project: { project_id: projMap.get(String(item.project_id))!, heading_id: null } };
    }
    const completed = Boolean(item.checked ?? item.is_completed);
    snapshot.tasks.push({
      id,
      title,
      notes: String(item.description ?? ''),
      processing: parent || completed ? 'processed' : 'inbox',
      parent,
      deadline: null,
      effort_minutes: null,
      lifecycle: completed ? { status: 'completed', at: now } : { status: 'open' },
      logged_at: null,
      trashed_at: null,
      assignee_id: null,
      created_by: userId,
      updated_by: userId,
      completed_by: completed ? userId : null,
      repeat_occurrence: null,
      source_url: null,
      tag_ids: [],
      created_at: now,
      updated_at: now,
    });
  }

  for (const sub of subtasks) {
    const text = String(sub.content ?? sub.title ?? '').trim();
    const parentTaskId = taskMap.get(String(sub.parent_id));
    if (!text) {
      skipped += 1;
      continue;
    }
    if (parentTaskId) {
      snapshot.checklist_items.push({
        id: newId(),
        task_id: parentTaskId,
        text,
        completed: Boolean(sub.checked ?? sub.is_completed),
        created_at: now,
        updated_at: now,
      });
    } else {
      warnings.push(`Flattened nested subtask "${text}" into top-level task.`);
      snapshot.tasks.push({
        id: newId(),
        title: text,
        notes: String(sub.description ?? ''),
        processing: 'inbox',
        parent: null,
        deadline: null,
        effort_minutes: null,
        lifecycle: { status: 'open' },
        logged_at: null,
        trashed_at: null,
        assignee_id: null,
        created_by: userId,
        updated_by: userId,
        completed_by: null,
        repeat_occurrence: null,
        source_url: null,
        tag_ids: [],
        created_at: now,
        updated_at: now,
      });
    }
  }

  return {
    snapshot,
    preview: {
      areas: 0,
      projects: snapshot.projects.length,
      headings: snapshot.headings.length,
      tasks: snapshot.tasks.length,
      checklist_items: snapshot.checklist_items.length,
      tags: snapshot.tags.length,
      skipped,
      warnings,
    },
  };
}

function parseMarkdownLocal(content: string, userId: string): LocalParsedImport {
  if (!content.trim()) throw new Error('Markdown payload is empty.');
  const now = Date.now();
  const snapshot = createEmptySnapshot();
  const warnings: string[] = [];
  let skipped = 0;

  let currentAreaId: string | null = null;
  let currentProject: Project | null = null;
  let currentHeadingId: string | null = null;
  let lastTask: Task | null = null;
  let lastTaskIndent = 0;

  const tagByName = new Map<string, string>();
  const ensureTag = (name: string): string => {
    const key = name.toLowerCase();
    const existing = tagByName.get(key);
    if (existing) return existing;
    const id = newId();
    tagByName.set(key, id);
    snapshot.tags.push({ id, name, parent_id: null, shortcut_slot: null, created_at: now, updated_at: now });
    return id;
  };

  for (const [idx, rawLine] of content.split(/\r?\n/).entries()) {
    const trimmed = rawLine.trim();
    if (!trimmed) continue;

    if (trimmed.startsWith('### ')) {
      const title = trimmed.slice(4).trim();
      if (!title) continue;
      if (!currentProject) {
        warnings.push(`Line ${idx + 1}: heading "${title}" had no parent ## Project; created "Imported Project".`);
        currentProject = {
          id: newId(),
          title: 'Imported Project',
          notes: '',
          area_id: currentAreaId,
          planning: 'active',
          deadline: null,
          evening_intent: false,
          lifecycle: { status: 'open' },
          logged_at: null,
          trashed_at: null,
          tag_ids: [],
          created_by: userId,
          updated_by: userId,
          created_at: now,
          updated_at: now,
        };
        snapshot.projects.push(currentProject);
      }
      currentHeadingId = newId();
      snapshot.headings.push({
        id: currentHeadingId,
        project_id: currentProject.id,
        title,
        archived_at: null,
        created_at: now,
        updated_at: now,
      });
      lastTask = null;
      continue;
    }

    if (trimmed.startsWith('## ')) {
      const title = trimmed.slice(3).trim();
      if (!title) continue;
      currentProject = {
        id: newId(),
        title,
        notes: '',
        area_id: currentAreaId,
        planning: 'active',
        deadline: null,
        evening_intent: false,
        lifecycle: { status: 'open' },
        logged_at: null,
        trashed_at: null,
        tag_ids: [],
        created_by: userId,
        updated_by: userId,
        created_at: now,
        updated_at: now,
      };
      snapshot.projects.push(currentProject);
      currentHeadingId = null;
      lastTask = null;
      continue;
    }

    if (trimmed.startsWith('# ')) {
      const name = trimmed.slice(2).trim();
      if (!name) continue;
      const area: Area = {
        id: newId(),
        name,
        tag_ids: [],
        created_by: userId,
        updated_by: userId,
        created_at: now,
        updated_at: now,
      };
      snapshot.areas.push(area);
      currentAreaId = area.id;
      currentProject = null;
      currentHeadingId = null;
      lastTask = null;
      continue;
    }

    const indent = rawLine.length - rawLine.trimStart().length;
    const match = /^[-*]\s+\[([ xX-])\]\s+(.+)$/.exec(trimmed);
    if (match) {
      const mark = match[1]!;
      const body = match[2]!.trim();
      if (lastTask && indent > lastTaskIndent) {
        snapshot.checklist_items.push({
          id: newId(),
          task_id: lastTask.id,
          text: body,
          completed: mark === 'x' || mark === 'X',
          created_at: now,
          updated_at: now,
        });
        continue;
      }

      const tagIds: string[] = [];
      let deadline: string | null = null;
      let scheduled: string | null = null;
      const titleParts: string[] = [];
      for (const tok of body.split(/\s+/)) {
        if (tok.startsWith('#') && tok.length > 1) {
          tagIds.push(ensureTag(tok.slice(1)));
        } else if (tok.startsWith('due:') && parseIsoDate(tok.slice(4))) {
          deadline = parseIsoDate(tok.slice(4));
        } else if (tok.startsWith('when:') && parseIsoDate(tok.slice(5))) {
          scheduled = parseIsoDate(tok.slice(5));
        } else {
          titleParts.push(tok);
        }
      }

      const parent: TaskParent | null = currentProject
        ? { project: { project_id: currentProject.id, heading_id: currentHeadingId } }
        : currentAreaId
          ? { area: currentAreaId }
          : null;
      const taskId = newId();
      const lifecycle =
        mark === 'x' || mark === 'X'
          ? ({ status: 'completed', at: now } as const)
          : mark === '-'
            ? ({ status: 'canceled', at: now } as const)
            : ({ status: 'open' } as const);

      const task: Task = {
        id: taskId,
        title: titleParts.join(' ') || body,
        notes: '',
        processing: parent || scheduled || mark !== ' ' ? 'processed' : 'inbox',
        parent,
        deadline,
        effort_minutes: null,
        lifecycle,
        logged_at: null,
        trashed_at: null,
        assignee_id: null,
        created_by: userId,
        updated_by: userId,
        completed_by: mark === 'x' || mark === 'X' ? userId : null,
        repeat_occurrence: null,
        source_url: null,
        tag_ids: tagIds,
        created_at: now,
        updated_at: now,
      };
      snapshot.tasks.push(task);
      lastTask = task;
      lastTaskIndent = indent;

      if (scheduled) {
        snapshot.user_task_plans.push({
          user_id: userId,
          task_id: taskId,
          planning: { scheduled },
          evening_intent: false,
          today_order: null,
          updated_at: now,
        });
      }
      continue;
    }

    if (lastTask && trimmed.startsWith('>')) {
      const noteLine = trimmed.slice(1).trimStart();
      lastTask.notes = lastTask.notes ? `${lastTask.notes}\n${noteLine}` : noteLine;
      continue;
    }

    skipped += 1;
  }

  if (
    snapshot.areas.length === 0 &&
    snapshot.projects.length === 0 &&
    snapshot.headings.length === 0 &&
    snapshot.tasks.length === 0
  ) {
    throw new Error('No Markdown headings or task items (- [ ] / - [x] / * [ ]) found.');
  }

  return {
    snapshot,
    preview: {
      areas: snapshot.areas.length,
      projects: snapshot.projects.length,
      headings: snapshot.headings.length,
      tasks: snapshot.tasks.length,
      checklist_items: snapshot.checklist_items.length,
      tags: snapshot.tags.length,
      skipped,
      warnings,
    },
  };
}

/**
 * Computes a dry-run import preview locally (zero side effects) for local-only mode.
 */
export function previewImportLocal(
  format: ImportFormat,
  content: string,
  options: { userId?: string; todayIso?: string } = {},
): LocalParsedImport {
  if (!content.trim()) {
    throw new Error('Import payload is empty.');
  }
  const userId = options.userId ?? '00000000-0000-7000-8000-000000000001';
  const todayIso = options.todayIso ?? localTodayIso();

  switch (format) {
    case 'opending_json':
      return parseOpendingJsonLocal(content);
    case 'things3_json':
      return parseThings3JsonLocal(content, userId, todayIso);
    case 'todoist_csv':
      return parseTodoistCsvLocal(content, userId);
    case 'todoist_json':
      return parseTodoistJsonLocal(content, userId);
    case 'markdown':
      return parseMarkdownLocal(content, userId);
  }
}

function remapTaskParent(
  parent: TaskParent | null,
  areaRemap: Map<string, string>,
  projRemap: Map<string, string>,
  headRemap: Map<string, string>,
): TaskParent | null {
  if (!parent) return null;
  if ('area' in parent) {
    return { area: areaRemap.get(parent.area) ?? parent.area };
  }
  if ('project' in parent) {
    return {
      project: {
        project_id: projRemap.get(parent.project.project_id) ?? parent.project.project_id,
        heading_id: parent.project.heading_id
          ? (headRemap.get(parent.project.heading_id) ?? parent.project.heading_id)
          : null,
      },
    };
  }
  return parent;
}

export function mergeSnapshots(base: Snapshot, incoming: Snapshot): Snapshot {
  // Remap IDs of incoming OpenDing snapshot whenever any collide with base,
  // updating all internal foreign keys across every entity collection.
  const existingAreaIds = new Set(base.areas.map((a) => a.id));
  const existingProjectIds = new Set(base.projects.map((p) => p.id));
  const existingTaskIds = new Set(base.tasks.map((t) => t.id));
  const existingTagIds = new Set(base.tags.map((t) => String(t.id)));
  const existingHeadingIds = new Set(base.headings.map((h) => String(h.id)));
  const existingChecklistIds = new Set(base.checklist_items.map((c) => String(c.id)));
  const existingReminderIds = new Set(base.reminders.map((r) => String(r.id)));
  const existingTemplateIds = new Set(base.repeat_templates.map((t) => String(t.id)));
  const existingExtRefIds = new Set(base.external_refs.map((e) => String(e.id)));

  const areaRemap = new Map<string, string>();
  const projRemap = new Map<string, string>();
  const headRemap = new Map<string, string>();
  const taskRemap = new Map<string, string>();
  const checklistRemap = new Map<string, string>();
  const tagRemap = new Map<string, string>();
  const templateRemap = new Map<string, string>();

  const remappedTags: Array<Record<string, unknown>> = incoming.tags.map((t) => {
    const oldId = String(t.id);
    const id = existingTagIds.has(oldId) ? newId() : oldId;
    tagRemap.set(oldId, id);
    return { ...t, id };
  });
  for (const t of remappedTags) {
    if (typeof t.parent_id === 'string' && tagRemap.has(t.parent_id)) {
      t.parent_id = tagRemap.get(t.parent_id)!;
    }
  }

  const mapTagIds = (ids: string[]) => ids.map((id) => tagRemap.get(id) ?? id);

  const remappedAreas = incoming.areas.map((a) => {
    const id = existingAreaIds.has(a.id) ? newId() : a.id;
    areaRemap.set(a.id, id);
    return { ...a, id, tag_ids: mapTagIds(a.tag_ids) };
  });

  const remappedProjects = incoming.projects.map((p) => {
    const id = existingProjectIds.has(p.id) ? newId() : p.id;
    projRemap.set(p.id, id);
    return {
      ...p,
      id,
      area_id: p.area_id ? (areaRemap.get(p.area_id) ?? p.area_id) : null,
      tag_ids: mapTagIds(p.tag_ids),
    };
  });

  const remappedHeadings = incoming.headings.map((h) => {
    const oldId = String(h.id);
    const id = existingHeadingIds.has(oldId) ? newId() : oldId;
    headRemap.set(oldId, id);
    const oldPid = String(h.project_id);
    return { ...h, id, project_id: projRemap.get(oldPid) ?? oldPid };
  });

  const remappedRepeatTemplates: Array<Record<string, unknown>> = incoming.repeat_templates.map(
    (tpl) => {
      const oldId = String(tpl.id);
      const id = existingTemplateIds.has(oldId) ? newId() : oldId;
      templateRemap.set(oldId, id);
      const rawParent = (tpl.parent ?? null) as TaskParent | null;
      return {
        ...tpl,
        id,
        parent: remapTaskParent(rawParent, areaRemap, projRemap, headRemap),
      };
    },
  );

  const remappedTasks = incoming.tasks.map((t) => {
    const id = existingTaskIds.has(t.id) ? newId() : t.id;
    taskRemap.set(t.id, id);
    const parent = remapTaskParent(t.parent, areaRemap, projRemap, headRemap);
    const repeat_occurrence = t.repeat_occurrence
      ? {
          ...t.repeat_occurrence,
          template_id:
            templateRemap.get(t.repeat_occurrence.template_id) ?? t.repeat_occurrence.template_id,
        }
      : null;
    return { ...t, id, parent, repeat_occurrence, tag_ids: mapTagIds(t.tag_ids) };
  });

  const remappedChecklist = incoming.checklist_items.map((c) => {
    const oldId = String(c.id);
    const id = existingChecklistIds.has(oldId) ? newId() : oldId;
    checklistRemap.set(oldId, id);
    return {
      ...c,
      id,
      task_id: taskRemap.get(String(c.task_id)) ?? String(c.task_id),
    };
  });

  const remappedPlans: UserTaskPlan[] = incoming.user_task_plans.map((p) => ({
    ...p,
    task_id: taskRemap.get(p.task_id) ?? p.task_id,
  }));

  const remappedReminders: Array<Record<string, unknown>> = incoming.reminders.map((r) => {
    const oldId = String(r.id);
    const id = existingReminderIds.has(oldId) ? newId() : oldId;
    const oldTid = String(r.task_id);
    return {
      ...r,
      id,
      task_id: taskRemap.get(oldTid) ?? oldTid,
    };
  });

  const remappedExternalRefs: Array<Record<string, unknown>> = incoming.external_refs.map((e) => {
    const oldId = String(e.id);
    const id = existingExtRefIds.has(oldId) ? newId() : oldId;
    const oldTid = String(e.task_id);
    return {
      ...e,
      id,
      task_id: taskRemap.get(oldTid) ?? oldTid,
    };
  });

  const anyIdRemap = new Map<string, string>();
  for (const map of [areaRemap, projRemap, headRemap, taskRemap, checklistRemap, tagRemap]) {
    for (const [oldId, nextId] of map.entries()) {
      anyIdRemap.set(oldId, nextId);
    }
  }

  const remappedOrderEntries = incoming.order_entries.map((entry) => {
    let context = entry.context;
    if (typeof context === 'object' && context !== null) {
      if ('area' in context) {
        context = { area: areaRemap.get(context.area) ?? context.area };
      } else if ('project' in context) {
        context = { project: projRemap.get(context.project) ?? context.project };
      } else if ('heading' in context) {
        context = { heading: headRemap.get(context.heading) ?? context.heading };
      } else if ('checklist' in context) {
        context = { checklist: taskRemap.get(context.checklist) ?? context.checklist };
      }
    }
    return {
      ...entry,
      context,
      item_id: anyIdRemap.get(entry.item_id) ?? entry.item_id,
    };
  });

  return {
    tasks: [...base.tasks, ...remappedTasks],
    user_task_plans: [...base.user_task_plans, ...remappedPlans],
    projects: [...base.projects, ...remappedProjects],
    areas: [...base.areas, ...remappedAreas],
    headings: [...base.headings, ...remappedHeadings],
    checklist_items: [...base.checklist_items, ...remappedChecklist],
    tags: [...base.tags, ...remappedTags],
    reminders: [...base.reminders, ...remappedReminders],
    repeat_templates: [...base.repeat_templates, ...remappedRepeatTemplates],
    order_entries: [...base.order_entries, ...remappedOrderEntries],
    external_refs: [...base.external_refs, ...remappedExternalRefs],
    share_grants: [...base.share_grants, ...incoming.share_grants],
  };
}

/**
 * Atomically commits an import in local-only mode via `engineClient.importJson`.
 */
export async function commitImportLocal(
  engineClient: EngineClient,
  format: ImportFormat,
  mode: ImportMode,
  content: string,
  todayIso: string = localTodayIso(),
): Promise<ImportPreview> {
  const parsed = previewImportLocal(format, content, {
    userId: engineClient.getUserId(),
    todayIso,
  });

  if (mode === 'replace') {
    await engineClient.importJson(JSON.stringify(parsed.snapshot));
    return parsed.preview;
  }

  let currentSnapshot = createEmptySnapshot();
  try {
    const exportedRaw = await engineClient.exportJson();
    const validated = validateBackupJson(exportedRaw);
    if (validated.ok) {
      currentSnapshot = validated.snapshot;
    }
  } catch {
    // Fall back to empty base if local snapshot export isn't initialized yet.
  }

  const merged = mergeSnapshots(currentSnapshot, parsed.snapshot);
  await engineClient.importJson(JSON.stringify(merged));
  return parsed.preview;
}
