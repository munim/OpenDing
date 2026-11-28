export type ImportFormat =
  | 'opending_json'
  | 'things3_json'
  | 'todoist_json'
  | 'todoist_csv'
  | 'markdown';

export type ImportMode = 'merge' | 'replace';

export interface ImportPreview {
  areas: number;
  projects: number;
  headings: number;
  tasks: number;
  checklist_items: number;
  tags: number;
  reminders?: number;
  repeat_templates?: number;
  skipped: number;
  warnings: string[];
}

export interface ImportRequest {
  format: ImportFormat;
  mode: ImportMode;
  content: string;
}

export interface ImportPreviewResponse extends ImportPreview {
  format: ImportFormat;
  mode: ImportMode;
}

export interface ImportCommitResponse extends ImportPreview {
  format: ImportFormat;
  mode: ImportMode;
  applied_ops: number;
  latest_seq: number;
}

export const IMPORT_FORMAT_LABELS: Record<ImportFormat, string> = {
  opending_json: 'OpenDing Backup (.json)',
  things3_json: 'Things 3 Export (.json)',
  todoist_json: 'Todoist Export (.json)',
  todoist_csv: 'Todoist CSV (.csv)',
  markdown: 'Markdown Checklist (.md)',
};
