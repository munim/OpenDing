import { getContext, onMount, setContext } from 'svelte';

type TaskSection = readonly { readonly id: string }[];
type ReadSections = () => readonly TaskSection[];
const KEY = Symbol('visible-task-rows');

/** One live reader from the mounted view. Section data, not DOM order, is authoritative. */
export class VisibleTaskRows {
  #readSections = $state.raw<ReadSections | null>(null);

  get ids(): readonly string[] {
    return this.#readSections?.().flatMap((section) => section.map((task) => task.id)) ?? [];
  }

  register(readSections: ReadSections): () => void {
    this.#readSections = readSections;
    return () => {
      if (this.#readSections === readSections) this.#readSections = null;
    };
  }
}

export function provideVisibleTaskRows(): VisibleTaskRows {
  return setContext(KEY, new VisibleTaskRows());
}

/** Register only while this view is mounted; props, filters and disclosures remain live in the reader. */
export function registerVisibleTaskSections(readSections: ReadSections): void {
  const rows = getContext<VisibleTaskRows | undefined>(KEY);
  if (rows) onMount(() => rows.register(readSections));
}
