<script lang="ts">
  import type { Area, Project } from '../../lib/engine/client';
  import type { TaskRowContext } from '../views/model';
  import type { ChecklistItemEntity } from './model';
  import TaskRow from './TaskRow.svelte';

  interface Props {
    context: TaskRowContext;
    todayIso: string;
    projects?: readonly Project[];
    areas?: readonly Area[];
    checklistItems: readonly ChecklistItemEntity[];
    onSelect?: (id: string, source?: 'click' | 'focus') => void;
    onExpand?: (id: string) => void;
    onToggleComplete?: (id: string) => void;
    onNavigateRow?: (dir: 'up' | 'down', id: string) => void;
  }

  let {
    context,
    todayIso,
    projects = [],
    areas = [],
    checklistItems,
    onSelect,
    onExpand,
    onToggleComplete,
    onNavigateRow,
  }: Props = $props();
</script>

<ul>
  <TaskRow
    {context}
    {todayIso}
    {projects}
    {areas}
    {checklistItems}
    {onSelect}
    {onExpand}
    {onToggleComplete}
    {onNavigateRow}
  >
    {#snippet checklistPeek({ items })}
      <div data-testid="mounted-checklist-peek">
        {#each items as step (step.id)}
          <span>{step.text}</span>
        {/each}
      </div>
    {/snippet}
  </TaskRow>
</ul>
