/**
 * Pure, XSS-safe lightweight Markdown AST/token parser for OpenDing notes.
 *
 * Pruned v62 cutline:
 * - Supports **bold**, *italic*, `code`, bullet/numbered lists, and safe http(s) links.
 * - ZERO Craft formatting toolbar and ZERO [[WikiLinks]].
 * - STRICT XSS SAFETY: never produces HTML strings; all text is emitted as plain
 *   data tokens rendered via Svelte template nodes. Unsafe URL schemes
 *   (javascript:, data:, vbscript:, etc.) are strictly rejected.
 */

export type InlineToken =
  | { type: 'text'; text: string }
  | { type: 'bold'; text: string }
  | { type: 'italic'; text: string }
  | { type: 'code'; text: string }
  | { type: 'link'; label: string; href: string };

export interface MarkdownListItem {
  lineIndex: number;
  tokens: InlineToken[];
}

export type MarkdownBlock =
  | { kind: 'blank'; lineIndex: number }
  | { kind: 'paragraph'; lineIndex: number; tokens: InlineToken[] }
  | { kind: 'ul'; lineIndex: number; items: MarkdownListItem[] }
  | { kind: 'ol'; lineIndex: number; start: number; items: MarkdownListItem[] };

const ALLOWED_PROTOCOLS = new Set(['http:', 'https:']);

/**
 * Validates and normalizes an external URL.
 * Only `http://` and `https://` URLs are permitted; all other schemes
 * (`javascript:`, `data:`, `vbscript:`, `file:`, etc.) return `null`.
 */
export function sanitizeUrl(raw: string): string | null {
  if (typeof raw !== 'string') return null;

  // Strip ASCII control characters and surrounding whitespace that could obfuscate schemes.
  let cleaned = '';
  for (let i = 0; i < raw.length; i += 1) {
    const code = raw.charCodeAt(i);
    if (code <= 0x1f || code === 0x7f) continue;
    cleaned += raw[i];
  }
  cleaned = cleaned.trim();
  if (!cleaned) return null;

  if (!/^https?:\/\//i.test(cleaned)) {
    return null;
  }

  try {
    const parsed = new URL(cleaned);
    if (!ALLOWED_PROTOCOLS.has(parsed.protocol.toLowerCase())) {
      return null;
    }
    return parsed.href;
  } catch {
    return null;
  }
}

/**
 * Splits trailing sentence punctuation off a bare URL (preserving balanced parentheses).
 */
function splitTrailingUrlPunctuation(rawUrl: string): { url: string; trailing: string } {
  let url = rawUrl;
  let trailing = '';

  while (url.length > 0) {
    const last = url[url.length - 1]!;
    if (last === '.' || last === ',' || last === ';' || last === ':' || last === '!' || last === '?') {
      trailing = last + trailing;
      url = url.slice(0, -1);
      continue;
    }
    if (last === ')') {
      const opens = (url.match(/\(/g) ?? []).length;
      const closes = (url.match(/\)/g) ?? []).length;
      if (closes > opens) {
        trailing = last + trailing;
        url = url.slice(0, -1);
        continue;
      }
    }
    break;
  }

  return { url, trailing };
}

function pushText(tokens: InlineToken[], text: string): void {
  if (!text) return;
  const prev = tokens[tokens.length - 1];
  if (prev && prev.type === 'text') {
    prev.text += text;
  } else {
    tokens.push({ type: 'text', text });
  }
}

/**
 * Tokenizes a single line into safe inline Markdown tokens.
 * Order of precedence:
 * 1. Inline code (`...`)
 * 2. Markdown link ([label](url)) — unsafe URLs degrade to plain text
 * 3. Bare http:// or https:// URL
 * 4. Bold (**...**)
 * 5. Italic (*...*)
 */
export function parseInline(line: string): InlineToken[] {
  if (!line) return [];

  const tokens: InlineToken[] = [];
  let cursor = 0;
  const len = line.length;

  while (cursor < len) {
    const ch = line[cursor]!;

    // 1. Inline code: `code`
    if (ch === '`') {
      const close = line.indexOf('`', cursor + 1);
      if (close > cursor + 1) {
        tokens.push({ type: 'code', text: line.slice(cursor + 1, close) });
        cursor = close + 1;
        continue;
      }
    }

    // 2. Markdown link: [label](url)
    if (ch === '[') {
      const closeBracket = line.indexOf(']', cursor + 1);
      if (closeBracket > cursor + 1 && line[closeBracket + 1] === '(') {
        const closeParen = line.indexOf(')', closeBracket + 2);
        if (closeParen > closeBracket + 2) {
          const label = line.slice(cursor + 1, closeBracket);
          const rawHref = line.slice(closeBracket + 2, closeParen);
          const safeHref = sanitizeUrl(rawHref);
          if (safeHref) {
            tokens.push({ type: 'link', label, href: safeHref });
          } else {
            // Strictly reject unsafe link schemes (javascript:, data:, vbscript:, etc.)
            // by degrading to inert plain text.
            pushText(tokens, label);
          }
          cursor = closeParen + 1;
          continue;
        }
      }
    }

    // 3. Bare http:// or https:// URL
    if (
      (ch === 'h' || ch === 'H') &&
      /^https?:\/\//i.test(line.slice(cursor, cursor + 8))
    ) {
      let end = cursor;
      while (end < len && !/\s/.test(line[end]!) && line[end] !== '<' && line[end] !== '>') {
        end += 1;
      }
      const rawCandidate = line.slice(cursor, end);
      const { url, trailing } = splitTrailingUrlPunctuation(rawCandidate);
      const safeHref = sanitizeUrl(url);
      if (safeHref) {
        tokens.push({ type: 'link', label: url, href: safeHref });
        if (trailing) {
          pushText(tokens, trailing);
        }
        cursor = end;
        continue;
      }
    }

    // 4. Bold: **text**
    if (ch === '*' && line[cursor + 1] === '*') {
      const close = line.indexOf('**', cursor + 2);
      if (close > cursor + 2) {
        const inner = line.slice(cursor + 2, close);
        if (inner.trim().length > 0) {
          tokens.push({ type: 'bold', text: inner });
          cursor = close + 2;
          continue;
        }
      }
    }

    // 5. Italic: *text* (not immediately followed by another *)
    if (ch === '*' && line[cursor + 1] !== '*') {
      let close = line.indexOf('*', cursor + 1);
      while (close !== -1 && line[close + 1] === '*') {
        close = line.indexOf('*', close + 2);
      }
      if (close > cursor + 1) {
        const inner = line.slice(cursor + 1, close);
        if (inner.trim().length > 0) {
          tokens.push({ type: 'italic', text: inner });
          cursor = close + 1;
          continue;
        }
      }
    }

    // Default: plain character
    pushText(tokens, ch);
    cursor += 1;
  }

  return tokens;
}

const BULLET_LINE_RE = /^\s*(?:[-*•])\s+(.*)$/;
const ORDERED_LINE_RE = /^\s*(\d+)[.)]\s+(.*)$/;

/**
 * Parses multi-line Markdown notes into structured block & inline AST tokens.
 */
export function parseMarkdown(source: string): MarkdownBlock[] {
  if (!source) return [];

  const lines = source.replace(/\r\n?/g, '\n').split('\n');
  const blocks: MarkdownBlock[] = [];

  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i]!;

    if (line.trim().length === 0) {
      blocks.push({ kind: 'blank', lineIndex: i });
      continue;
    }

    const bulletMatch = BULLET_LINE_RE.exec(line);
    if (bulletMatch) {
      const item: MarkdownListItem = {
        lineIndex: i,
        tokens: parseInline(bulletMatch[1] ?? ''),
      };
      const prev = blocks[blocks.length - 1];
      if (prev && prev.kind === 'ul') {
        prev.items.push(item);
      } else {
        blocks.push({ kind: 'ul', lineIndex: i, items: [item] });
      }
      continue;
    }

    const orderedMatch = ORDERED_LINE_RE.exec(line);
    if (orderedMatch) {
      const start = Number.parseInt(orderedMatch[1] ?? '1', 10) || 1;
      const item: MarkdownListItem = {
        lineIndex: i,
        tokens: parseInline(orderedMatch[2] ?? ''),
      };
      const prev = blocks[blocks.length - 1];
      if (prev && prev.kind === 'ol') {
        prev.items.push(item);
      } else {
        blocks.push({ kind: 'ol', lineIndex: i, start, items: [item] });
      }
      continue;
    }

    blocks.push({
      kind: 'paragraph',
      lineIndex: i,
      tokens: parseInline(line),
    });
  }

  return blocks;
}

/**
 * Computes the character offset of the end of `lineIndex` within `source`
 * so clicking a rendered line focuses the raw textarea at that line.
 */
export function lineEndOffset(source: string, lineIndex: number): number {
  const normalized = source.replace(/\r\n?/g, '\n');
  const lines = normalized.split('\n');
  const clamped = Math.max(0, Math.min(lineIndex, lines.length - 1));
  let offset = 0;
  for (let i = 0; i <= clamped; i += 1) {
    offset += lines[i]!.length;
    if (i < clamped) offset += 1;
  }
  return offset;
}
